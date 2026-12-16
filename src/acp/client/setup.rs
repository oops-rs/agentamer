//! One outstanding setup call. Only an exact successful load can reach Ready as restored.
use super::*;
use anyhow::ensure;

fn valid(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 4096 && !id.contains(char::is_control)
}

// Unsupported extensions are ignored. A malformed known replay item must
// not appear to have restored valid history.
fn valid_replay(update: &Value) -> bool {
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk" | "user_message_chunk" | "agent_thought_chunk") => {
            let content = &update["content"];
            match content["type"].as_str() {
                Some("text") => content["text"].is_string(),
                Some("image" | "audio") => {
                    content["data"].is_string() && content["mimeType"].is_string()
                }
                Some("resource") => content["resource"]["uri"].is_string(),
                Some("resource_link") => content["uri"].is_string(),
                _ => false,
            }
        }
        Some("tool_call" | "tool_call_update") => {
            update["toolCallId"].as_str().is_some_and(valid)
                && update.get("content").is_none_or(Value::is_array)
                && update.get("status").is_none_or(Value::is_string)
        }
        Some("usage_update") => update["used"].is_u64() && update["size"].is_u64(),
        Some("plan") => update["entries"].is_array(),
        Some("available_commands_update") => update["availableCommands"].is_array(),
        Some("config_option_update" | "config_options_update") => {
            update["configOptions"].is_array()
        }
        Some("current_mode_update") => update["currentModeId"].is_string(),
        Some(other) => valid(other),
        None => false,
    }
}

fn pairs(value: &Value) -> bool {
    value.as_array().is_some_and(|pairs| {
        pairs
            .iter()
            .all(|entry| entry["name"].as_str().is_some_and(valid) && entry["value"].is_string())
    })
}

fn mcp(servers: &[Value], caps: &Value) -> anyhow::Result<()> {
    for server in servers {
        ensure!(
            server["name"].as_str().is_some_and(valid),
            "invalid MCP server name"
        );
        match server.get("type").and_then(Value::as_str) {
            None if server.get("type").is_none() => {
                ensure!(
                    server["command"].as_str().is_some_and(valid)
                        && server["args"]
                            .as_array()
                            .is_some_and(|v| v.iter().all(Value::is_string))
                        && pairs(&server["env"]),
                    "invalid stdio MCP descriptor"
                );
            }
            Some(kind @ ("http" | "sse")) => {
                ensure!(
                    caps["mcpCapabilities"][kind] == true,
                    "unsupported ACP MCP transport"
                );
                ensure!(
                    server["url"].as_str().is_some_and(valid) && pairs(&server["headers"]),
                    "invalid network MCP descriptor"
                );
            }
            _ => anyhow::bail!("invalid ACP MCP transport"),
        }
    }
    Ok(())
}

impl Engine {
    async fn exchange(&mut self, method: &str, params: Value) -> Result<Value, LoadFailure> {
        use LoadFailure::*;
        let id = self.send(method, params).map_err(|_| Ambiguous)?;
        let loading = method == "session/load";
        let mut replay = false;
        let response = tokio::time::timeout(self.config.setup_timeout, async {
            loop {
                let message = self
                    .incoming
                    .recv()
                    .await
                    .ok_or(Ambiguous)?
                    .map_err(|_| Ambiguous)?;
                match message {
                    Incoming::Response {
                        id: received,
                        result,
                    } if received == id => {
                        let result = result.map_err(|e| match e.code {
                            -32601 => Unsupported,
                            -32002 if e.session_id.as_ref() == Some(&self.session_id) => Missing,
                            -32002 => Ambiguous,
                            -32603 | -32700 => Ambiguous,
                            _ => Rejected,
                        })?;
                        if !result.is_object() {
                            return Err(Ambiguous);
                        }
                        if loading
                            && result
                                .get("sessionId")
                                .is_some_and(|s| s.as_str() != Some(&self.session_id))
                        {
                            return Err(IdentityMismatch);
                        }
                        return Ok(result);
                    }
                    Incoming::Notification { method, params } if method == "session/update" => {
                        if !loading {
                            // A new session has no proven identity before its response.
                            continue;
                        }
                        if params["sessionId"].as_str() != Some(&self.session_id) {
                            return Err(IdentityMismatch);
                        }
                        if !valid_replay(&params["update"]) {
                            return Err(Ambiguous);
                        }
                        replay = true;
                        self.on_incoming(Incoming::Notification { method, params })
                            .await
                            .map_err(|_| Ambiguous)?;
                        if self.failed.load(Ordering::Relaxed) {
                            return Err(PartialReplay);
                        }
                    }
                    Incoming::Request { id, .. } => {
                        replay |= loading;
                        self.out
                            .respond(id, Err(RpcError::new(-32600, "session not ready")))
                            .map_err(|_| Ambiguous)?
                    }
                    Incoming::Response { .. } => return Err(Ambiguous),
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or(Err(Timeout));
        match response {
            Err(e) if replay && e != IdentityMismatch => Err(PartialReplay),
            r => r,
        }
    }

    pub(super) async fn open(&mut self) -> anyhow::Result<()> {
        ensure!(
            self.config.cwd.is_absolute() && self.config.cwd.to_str().is_some(),
            "invalid ACP workspace"
        );
        if let Some(w) = &self.workspace {
            w.root()?;
        }
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": {
                    "readTextFile": self.config.readable(),
                    "writeTextFile": self.config.writable()
                },
                "terminal": self.config.executable()
            },
            "clientInfo": {
                "name": self.config.client_name,
                "version": self.config.client_version
            }
        });
        let init = self
            .exchange("initialize", params)
            .await
            .map_err(|_| anyhow::anyhow!("ACP initialization failed"))?;
        ensure!(
            init["protocolVersion"].as_u64() == Some(PROTOCOL_VERSION),
            "unsupported ACP protocol version"
        );
        let caps = &init["agentCapabilities"];
        ensure!(
            caps.is_object()
                && caps.get("loadSession").is_none_or(Value::is_boolean)
                && caps.get("mcpCapabilities").is_none_or(|mcp| {
                    mcp.is_object()
                        && ["http", "sse"]
                            .iter()
                            .all(|key| mcp.get(*key).is_none_or(Value::is_boolean))
                }),
            "invalid ACP capabilities"
        );
        mcp(&self.config.mcp_servers, caps)?;
        let load_session = caps["loadSession"] == true;
        let mut fallback = None;
        let mut params = json!({"cwd":self.config.cwd,"mcpServers":self.config.mcp_servers});
        let start = self.config.session.clone();
        let mut previous = None;
        let mut opened = None;
        if let SessionStart::PreferResume { session_id }
        | SessionStart::RequireResume { session_id } = &start
        {
            ensure!(valid(session_id), LoadFailure::IdentityMismatch);
            previous = Some(session_id);
            let result = if load_session {
                self.session_id = session_id.clone();
                self.emit(AcpEvent::Replaying);
                params["sessionId"] = json!(session_id);
                self.exchange("session/load", params.clone()).await
            } else {
                Err(LoadFailure::Unsupported)
            };
            match result {
                Ok(v) => opened = Some(v),
                Err(e @ (LoadFailure::Missing | LoadFailure::Unsupported))
                    if matches!(start, SessionStart::PreferResume { .. }) =>
                {
                    self.session_id.clear();
                    fallback = Some(e);
                }
                Err(e) => return Err(e.into()),
            }
        }
        let loaded = opened.is_some();
        let result = if let Some(result) = opened {
            result
        } else {
            if let Some(obj) = params.as_object_mut() {
                obj.remove("sessionId");
            }
            let result = self
                .exchange("session/new", params)
                .await
                .map_err(|_| anyhow::anyhow!("ACP session creation failed"))?;
            self.session_id = result["sessionId"]
                .as_str()
                .filter(|s| valid(s))
                .context("invalid ACP session ID")?
                .to_owned();
            ensure!(
                previous != Some(&self.session_id),
                LoadFailure::IdentityMismatch
            );
            result
        };
        self.tool_calls.clear();
        if let Some(modes) = result.get("modes").filter(|m| !m.is_null()) {
            self.modes =
                Some(serde_json::from_value(modes.clone()).map_err(|_| LoadFailure::Ambiguous)?)
        }
        if let Some(options) = result.get("configOptions").filter(|o| !o.is_null()) {
            ensure!(options.is_array(), LoadFailure::Ambiguous);
            self.config_options = parse_config_options(options);
        }
        let info = |key: &str| init["agentInfo"][key].as_str().map(str::to_owned);
        self.ready.store(true, Ordering::Release);
        self.emit(AcpEvent::Ready(SessionInfo {
            session_id: self.session_id.clone(),
            loaded,
            load_session,
            fallback,
            capabilities: caps.clone(),
            agent_name: info("title").or_else(|| info("name")),
            agent_version: info("version"),
            modes: self.modes.clone(),
            config_options: self.config_options.clone(),
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_negotiation_never_drops_a_server() {
        let mut servers = vec![json!({"name":"local","command":"example","args":[],"env":[]})];
        assert!(mcp(&servers, &json!({})).is_ok());
        for kind in ["http", "sse"] {
            servers.truncate(1);
            servers.push(json!({"name":"net","type":kind,"url":"https://example.invalid","headers":[{"name":"X-Test","value":"private"}]}));
            assert!(mcp(&servers, &json!({})).is_err());
            let caps = json!({"mcpCapabilities":{(kind):true}});
            assert!(mcp(&servers, &caps).is_ok());
            servers[1]["headers"][0]["value"] = Value::Null;
            let error = mcp(&servers, &caps).unwrap_err();
            assert!(!format!("{error:?}").contains("example.invalid"));
        }
    }
}
