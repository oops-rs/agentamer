//! A borrowed, flat Protobuf view. Recursion depth is fixed by the call sites.
#[derive(Clone, Copy, Debug)]
pub(super) struct Invalid;
pub(super) type Checked<T> = Result<T, Invalid>;

#[derive(Clone, Copy)]
enum Wire<'a> {
    Integer(u64),
    Data(&'a [u8]),
    Fixed,
}

pub(super) struct Fields<'a>(Vec<(u32, Wire<'a>)>);

fn consume<'a>(input: &mut &'a [u8], len: usize) -> Checked<&'a [u8]> {
    let (part, rest) = input.split_at_checked(len).ok_or(Invalid)?;
    *input = rest;
    Ok(part)
}

fn integer(input: &mut &[u8]) -> Checked<u64> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let byte = consume(input, 1)?[0];
        if shift == 63 && byte > 1 {
            return Err(Invalid);
        }
        n |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(n);
        }
    }
    Err(Invalid)
}

impl<'a> Fields<'a> {
    pub(super) fn parse(mut input: &'a [u8]) -> Checked<Self> {
        let mut fields = Vec::new();
        while !input.is_empty() {
            if fields.len() >= 65536 {
                return Err(Invalid);
            }
            let key = u32::try_from(integer(&mut input)?).map_err(|_| Invalid)?;
            if key < 8 {
                return Err(Invalid);
            }
            let field = match key & 7 {
                0 => Wire::Integer(integer(&mut input)?),
                1 | 5 => {
                    consume(&mut input, if key & 7 == 1 { 8 } else { 4 })?;
                    Wire::Fixed
                }
                2 => {
                    let len = usize::try_from(integer(&mut input)?).map_err(|_| Invalid)?;
                    Wire::Data(consume(&mut input, len)?)
                }
                _ => return Err(Invalid),
            };
            fields.push((key >> 3, field));
        }
        Ok(Self(fields))
    }

    fn all(&self, tag: u32) -> impl Iterator<Item = Wire<'a>> {
        self.0
            .iter()
            .filter_map(move |&(n, w)| (tag == n).then_some(w))
    }

    fn single(&self, tag: u32) -> Checked<Option<Wire<'a>>> {
        let mut items = self.all(tag);
        let first = items.next();
        if items.next().is_some() {
            return Err(Invalid);
        }
        Ok(first)
    }

    pub(super) fn number(&self, tag: u32) -> Checked<Option<u64>> {
        match self.single(tag)? {
            Some(Wire::Integer(n)) => Ok(Some(n)),
            None => Ok(None),
            _ => Err(Invalid),
        }
    }

    fn data(&self, tag: u32) -> Checked<Option<&'a [u8]>> {
        match self.single(tag)? {
            Some(Wire::Data(b)) => Ok(Some(b)),
            None => Ok(None),
            _ => Err(Invalid),
        }
    }

    pub(super) fn text(&self, tag: u32) -> Checked<Option<&'a str>> {
        self.data(tag)?
            .map(|b| std::str::from_utf8(b).map_err(|_| Invalid))
            .transpose()
    }

    pub(super) fn nested(&self, tag: u32) -> Checked<Self> {
        Self::parse(self.data(tag)?.unwrap_or_default())
    }

    pub(super) fn required(&self, tag: u32) -> Checked<Self> {
        Self::parse(self.data(tag)?.ok_or(Invalid)?)
    }

    #[cfg(feature = "transcript-content")]
    pub(super) fn messages(&self, tag: u32) -> impl Iterator<Item = Checked<Self>> {
        self.all(tag).map(|w| match w {
            Wire::Data(b) => Self::parse(b),
            _ => Err(Invalid),
        })
    }

    pub(super) fn user_text(&self) -> Checked<Option<String>> {
        let mut parts = Vec::new();
        for item in self.all(3) {
            let Wire::Data(b) = item else {
                return Err(Invalid);
            };
            if let Some(text) = Fields::parse(b)?.text(1)? {
                parts.push(text);
            }
        }
        if parts.is_empty() {
            Ok(self.text(2)?.map(str::to_owned))
        } else {
            Ok(Some(parts.join("\n")))
        }
    }

    pub(super) fn first_step(&self) -> Checked<Option<i64>> {
        let mut first = None;
        for wire in self.all(2) {
            let mut add = |n| -> Checked<()> {
                first.get_or_insert(i64::from(u32::try_from(n).map_err(|_| Invalid)?));
                Ok(())
            };
            match wire {
                Wire::Integer(n) => add(n)?,
                Wire::Data(mut bytes) => {
                    while !bytes.is_empty() {
                        add(integer(&mut bytes)?)?;
                    }
                }
                Wire::Fixed => return Err(Invalid),
            }
        }
        Ok(first)
    }
}

impl Fields<'_> {
    pub(super) fn timestamp(&self, field: u32) -> Checked<Option<String>> {
        if let Some(Wire::Integer(raw)) = self.single(field)? {
            let (seconds, nanos) = if raw >= 1_000_000_000_000 {
                (raw / 1000, (raw % 1000) * 1_000_000)
            } else {
                (raw, 0)
            };
            return Ok((seconds <= 253_402_300_799).then(|| format!("{seconds}.{nanos:09}")));
        }
        let Some(bytes) = self.data(field)? else {
            return Ok(None);
        };
        let time = Fields::parse(bytes)?;
        let seconds = time.number(1)?.unwrap_or_default();
        let nanos = time.number(2)?.unwrap_or_default();
        if seconds > 253_402_300_799 || nanos >= 1_000_000_000 {
            return Err(Invalid);
        }
        Ok(Some(format!("{seconds}.{nanos:09}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_keys_lengths_and_overflow() {
        for bytes in [
            &[0, 0][..],
            &[8, 128],
            &[10, 2, 3],
            &[11],
            &[8, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2],
            &[128, 128, 128, 128, 16, 0],
        ] {
            assert!(Fields::parse(bytes).is_err());
        }
        let mut mixed = vec![9; 9];
        mixed.extend([29, 0, 0, 0, 0, 18, 2, 42, 43]);
        assert_eq!(
            Fields::parse(&mixed).unwrap().first_step().unwrap(),
            Some(42)
        );
        assert!(Fields::parse(&[8, 1].repeat(65537)).is_err());
    }
}
