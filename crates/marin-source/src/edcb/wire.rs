//! CtrlCmd encoding: little endian, and every string, vector and struct carries its byte length.
//! Lengths come from the network, so each block is read from a slice cut to its declared end.

pub(super) const RELAY_VIEW_STREAM: i32 = 301;
pub(super) const ENUM_SERVICE: i32 = 1021;
pub(super) const ENUM_PG_INFO_EX: i32 = 1029;
pub(super) const FILE_COPY: i32 = 1060;
pub(super) const NWTV_ID_SET_CH: i32 = 1073;
pub(super) const NWTV_ID_CLOSE: i32 = 1074;

pub(super) const SUCCESS: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

type Result<T> = std::result::Result<T, Malformed>;

#[derive(Debug, Clone, Copy)]
pub(super) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len).ok_or(Malformed)?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| Malformed)
    }

    pub(super) fn u8(&mut self) -> Result<u8> {
        self.array().map(|[b]| b)
    }

    pub(super) fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub(super) fn i32(&mut self) -> Result<i32> {
        self.array().map(i32::from_le_bytes)
    }

    /// The rest of a block whose length field counts itself.
    fn block(&mut self) -> Result<Reader<'a>> {
        let len = usize::try_from(self.i32()?).map_err(|_| Malformed)?;
        self.take(len.checked_sub(4).ok_or(Malformed)?).map(Reader)
    }

    /// The fields of a struct. Fields a newer server appends stay unread.
    pub(super) fn structure(&mut self) -> Result<Reader<'a>> {
        self.block()
    }

    /// The fields of a struct that is sent as an empty block when absent.
    pub(super) fn optional(&mut self) -> Result<Option<Reader<'a>>> {
        let fields = self.block()?;
        Ok((!fields.0.is_empty()).then_some(fields))
    }

    pub(super) fn string(&mut self) -> Result<String> {
        let text = self.block()?.0;
        let (units, _) = text.as_chunks::<2>();
        let (_nul, units) = units.split_last().ok_or(Malformed)?;
        Ok(
            char::decode_utf16(units.iter().map(|&unit| u16::from_le_bytes(unit)))
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect(),
        )
    }

    pub(super) fn vector<T>(
        &mut self,
        mut item: impl FnMut(&mut Reader<'a>) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = self.block()?;
        let count = items.i32()?;
        if count < 0 {
            return Err(Malformed);
        }
        (0..count).map(|_| item(&mut items)).collect()
    }
}

pub(super) fn string(text: &str) -> Vec<u8> {
    let units: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    structure(&units)
}

pub(super) fn structure(fields: &[u8]) -> Vec<u8> {
    let len = i32::try_from(fields.len() + 4).expect("requests are short");
    [&len.to_le_bytes(), fields].concat()
}

pub(super) fn i64_vector(items: &[i64]) -> Vec<u8> {
    let count = i32::try_from(items.len()).expect("requests are short");
    let mut body = count.to_le_bytes().to_vec();
    body.extend(items.iter().flat_map(|item| item.to_le_bytes()));
    structure(&body)
}
