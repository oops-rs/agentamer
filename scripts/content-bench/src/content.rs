use super::*;

fn observe(page: &ContentPage, c: &Case, start: Option<usize>) -> Stats {
    let mut count = 0;
    for record in black_box(&page.records) {
        match record.event.kind {
            Kind::ToolCall if (c.tools || c.width == 0) && c.format == "agy" => {
                assert!(record.blocks.is_empty())
            }
            Kind::Message(Role::User) | Kind::ToolResult => {
                let (text, tool) = match (record.event.kind, record.blocks.as_slice()) {
                    (Kind::ToolResult, [Block::Output(s)]) => (s, true),
                    (Kind::Message(Role::User), [Block::Text(s)]) => (s, false),
                    _ => panic!("unexpected content"),
                };
                if c.width != 0 {
                    assert_eq!(text.len(), c.width);
                    assert_eq!(tool, c.tools);
                }
                if let Some(i) = start {
                    assert_eq!(tool, c.is_tool(i + count));
                    assert!(
                        *text == c.payload(i + count),
                        "wrong payload at {}",
                        i + count
                    );
                }
                count += 1;
            }
            Kind::SessionStarted | Kind::Metadata => assert!(record.blocks.is_empty()),
            other => panic!("unexpected {other:?}"),
        }
    }
    Stats {
        count,
        bytes: page.bytes_read,
    }
}
pub fn run(c: &Case) {
    let size = if c.width > 4096 { 8 } else { 64 };
    let limits = Limits {
        records: size,
        ..Limits::default()
    };
    let latest = measure("latest", 21, size, || {
        let reader = Transcript::open(c.source()).unwrap();
        let page = reader.content().latest(limits).unwrap();
        (observe(&page, c, None), page)
    });
    observe(&latest, c, Some(c.n - size));
    let source = Transcript::open(c.source()).unwrap();
    let reader = source.content();
    let previous = measure("before", 21, size, || {
        let page = reader
            .before(latest.earlier.as_ref().unwrap(), limits)
            .unwrap();
        (observe(&page, c, None), page)
    });
    observe(&previous, c, Some(c.n - 2 * size));
    drop(previous);
    drop(latest);
    let scan = |verify: bool| {
        let mut cursor = ContentCursor::default();
        let mut stats = Stats::default();
        for _ in 0..=c.n + 1 {
            let page = reader.poll(&cursor, Limits::default()).unwrap();
            let result = observe(&page, c, verify.then_some(stats.count));
            stats.bytes += result.bytes;
            stats.count += result.count;
            cursor = page.next;
            if !page.more {
                return (stats, cursor);
            }
        }
        panic!("reader stalled")
    };
    let end = measure("replay", 21, c.n, || scan(false));
    measure("idle", 51, 0, || {
        let page = reader.poll(&end, Limits::default()).unwrap();
        (observe(&page, c, None), ())
    });
    assert_eq!(scan(true).0.count, c.n);
    c.fixture(true);
    let stale = measure("append", 51, 1, || {
        let page = reader.poll(&end, Limits::default()).unwrap();
        (observe(&page, c, None), page.next)
    });
    observe(&reader.poll(&end, Limits::default()).unwrap(), c, Some(c.n));
    c.truncate();
    measure("reset", 51, 0, || {
        assert!(matches!(
            reader.poll(&stale, Limits::default()),
            Err(Error::Reset)
        ));
        (Stats::default(), ())
    });
}
