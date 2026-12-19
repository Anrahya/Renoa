//! Bounded, zero-dependency protobuf wire reader (proto3 binary format).
//!
//! All wire lengths, varints, string sizes, and nesting depths are validated
//! up front so corrupted or adversarial frames fail cleanly without panicking.

const MAX_DEPTH: usize = 8;
pub(super) const MAX_STRING_BYTES: usize = 256;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum ProtoError {
    #[error("protobuf frame truncated")]
    Truncated,
    #[error("protobuf varint overflow")]
    VarintOverflow,
    #[error("protobuf wire type {0} is unsupported")]
    UnsupportedWireType(u8),
    #[error("protobuf nesting depth exceeded")]
    DepthExceeded,
    #[error("protobuf collection limit exceeded")]
    CollectionLimit,
    #[error("protobuf string is not valid UTF-8")]
    InvalidUtf8,
}

pub(super) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    pub(super) const fn new(buf: &'a [u8], depth: usize) -> Self {
        Self { buf, pos: 0, depth }
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    pub(super) fn read_tag(&mut self) -> Result<(u32, u8), ProtoError> {
        if self.depth > MAX_DEPTH {
            return Err(ProtoError::DepthExceeded);
        }
        let raw = self.read_varint()?;
        let wire = u8::try_from(raw & 0x07).unwrap_or(7);
        let field = u32::try_from(raw >> 3).map_err(|_| ProtoError::VarintOverflow)?;
        if field == 0 {
            return Err(ProtoError::VarintOverflow);
        }
        Ok((field, wire))
    }

    pub(super) fn read_varint(&mut self) -> Result<u64, ProtoError> {
        let mut value = 0_u64;
        let mut shift = 0_u32;
        for _ in 0..10 {
            let byte = *self.buf.get(self.pos).ok_or(ProtoError::Truncated)?;
            self.pos += 1;
            let low = u64::from(byte & 0x7F);
            if shift == 63 && low > 1 {
                return Err(ProtoError::VarintOverflow);
            }
            value |= low << shift;
            if (byte & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(ProtoError::VarintOverflow)
    }

    pub(super) fn read_f64(&mut self) -> Result<f64, ProtoError> {
        let end = self.pos.checked_add(8).ok_or(ProtoError::Truncated)?;
        let slice = self.buf.get(self.pos..end).ok_or(ProtoError::Truncated)?;
        self.pos = end;
        let arr: [u8; 8] = slice.try_into().map_err(|_| ProtoError::Truncated)?;
        Ok(f64::from_le_bytes(arr))
    }

    pub(super) fn read_bytes(&mut self) -> Result<&'a [u8], ProtoError> {
        let len = usize::try_from(self.read_varint()?).map_err(|_| ProtoError::Truncated)?;
        let end = self.pos.checked_add(len).ok_or(ProtoError::Truncated)?;
        let slice = self.buf.get(self.pos..end).ok_or(ProtoError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    pub(super) fn read_string(&mut self) -> Result<String, ProtoError> {
        let bytes = self.read_bytes()?;
        if bytes.len() > MAX_STRING_BYTES {
            return Err(ProtoError::CollectionLimit);
        }
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ProtoError::InvalidUtf8)
    }

    pub(super) fn skip(&mut self, wire: u8) -> Result<(), ProtoError> {
        match wire {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => {
                let end = self.pos.checked_add(8).ok_or(ProtoError::Truncated)?;
                if end > self.buf.len() {
                    return Err(ProtoError::Truncated);
                }
                self.pos = end;
                Ok(())
            }
            2 => {
                let _ = self.read_bytes()?;
                Ok(())
            }
            5 => {
                let end = self.pos.checked_add(4).ok_or(ProtoError::Truncated)?;
                if end > self.buf.len() {
                    return Err(ProtoError::Truncated);
                }
                self.pos = end;
                Ok(())
            }
            other => Err(ProtoError::UnsupportedWireType(other)),
        }
    }
}

pub(super) fn finite_f64(value: f64) -> Option<f64> {
    value.is_finite().then_some(value)
}

pub(super) const fn varint_to_i64(raw: u64) -> i64 {
    i64::from_ne_bytes(raw.to_ne_bytes())
}
