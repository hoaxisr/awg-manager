//! Домен из приветствия TLS (B5). Приветствие приходит кусками и целиком под властью устройства.

/// Что нашлось в начале потока клиента.
#[derive(Debug, PartialEq, Eq)]
pub enum Hello<'a> {
    Name(&'a str),
    /// Домена нет или байты не складываются в приветствие.
    Nameless,
    /// Домен может быть дальше.
    Partial,
}

/// Куска не хватило.
struct End;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], End> {
        let (part, rest) = self.0.split_at_checked(n).ok_or(End)?;
        self.0 = rest;
        Ok(part)
    }

    /// Число из `n` байт.
    fn number(&mut self, n: usize) -> Result<usize, End> {
        Ok(self.take(n)?.iter().fold(0, |sum, b| sum << 8 | usize::from(*b)))
    }

    /// Поле с длиной из `n` байт впереди.
    fn field(&mut self, n: usize) -> Result<&'a [u8], End> {
        let len = self.number(n)?;
        self.take(len)
    }
}

pub fn read(stream: &[u8]) -> Hello<'_> {
    let Some((head, body)) = stream.split_first_chunk::<5>() else { return Hello::Partial };
    if head[..2] != [0x16, 3] {
        return Hello::Nameless;
    }
    let record = usize::from(u16::from_be_bytes([head[3], head[4]]));
    match name(&body[..record.min(body.len())]) {
        Ok(Some(name)) => Hello::Name(name),
        Err(End) if body.len() < record => Hello::Partial,
        _ => Hello::Nameless,
    }
}

fn name(record: &[u8]) -> Result<Option<&str>, End> {
    let mut all = Reader(record);
    if all.number(1)? != 1 {
        return Ok(None);
    }
    // Длина сообщения, версия и случайное число.
    all.take(3 + 2 + 32)?;
    // Сессия, шифры, сжатие.
    for size in [1, 2, 1] {
        all.field(size)?;
    }
    all.number(2)?;
    loop {
        let kind = all.number(2)?;
        let value = all.field(2)?;
        if kind == 0 {
            let mut list = Reader(value);
            list.number(2)?;
            let host = list.number(1)? == 0;
            return Ok(list.field(2).ok().filter(|_| host).and_then(|name| std::str::from_utf8(name).ok()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::hello;
    use super::*;

    // B5. Мутации: начало приветствия — «домена нет»; целое без домена — «ещё не всё»; вид имени не сверен → красный.
    #[test]
    fn hello_b5_names_the_site_or_asks_for_more() {
        let whole = hello("forum.example.com");
        assert_eq!(read(&whole), Hello::Name("forum.example.com"));
        let at = whole.len() - "forum.example.com".len();
        for n in 0..at {
            assert_eq!(read(&whole[..n]), Hello::Partial, "{n}");
        }
        let mut other = whole.clone();
        other[at - 3] = 1;
        assert_eq!(read(&other), Hello::Nameless, "не имя узла");
        other = whole.clone();
        other[5] = 2;
        assert_eq!(read(&other), Hello::Nameless, "не приветствие клиента");
        // Та же запись, но расширение не то: до домена не дошли, а запись кончилась.
        other = whole;
        other[at - 8] = 9;
        assert_eq!(read(&other), Hello::Nameless);
        assert_eq!(read(b"GET / HTTP/1.1"), Hello::Nameless);
    }

    // B5. Испорченный байт в любом месте не роняет и не уводит за край.
    #[test]
    fn hello_b5_survives_any_broken_byte() {
        let whole = hello("forum.example.com");
        for at in 0..whole.len() {
            for value in [0, 0x7f, 0xff] {
                let mut raw = whole.clone();
                raw[at] = value;
                let _ = read(&raw);
            }
        }
    }
}
