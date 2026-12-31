//! The only multi-value operation is a title and its matching publisher.
//! Keep the raw UTF-16 bytes of each field, not a reconstructed display string.
use super::*;

pub(super) fn safe_layers(raw: &str) -> bool {
    // Reject the entire value on any privilege flag, unknown/custom option,
    // parameter, conflicting mode, duplicate, or unexpected separator.
    let flags = raw.strip_prefix("~ ").unwrap_or(raw);
    let mut seen = 0u8;
    for flag in flags.split(' ') {
        let bit = match flag {
            "WINXPSP2" | "WINXPSP3" | "VISTARTM" | "VISTASP1" | "VISTASP2" | "WIN7RTM"
            | "WIN8RTM" => 1,
            "HIGHDPIAWARE" | "DPIUNAWARE" => 2,
            "DISABLEDXMAXIMIZEDWINDOWEDMODE" => 4,
            "DISABLETHEMES" => 8,
            "DISABLEDWM" => 16,
            "640X480" => 32,
            "256COLOR" | "16BITCOLOR" => 64,
            _ => return false,
        };
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    seen != 0
}

pub(super) struct Contents<'a> {
    pub primary: &'a [u8],
    pub company: Option<&'a [u8]>,
}

impl Binding {
    pub(super) fn fields<'a>(&self, data: &'a [u8]) -> io::Result<Contents<'a>> {
        if !self.paired() {
            return Ok(Contents {
                primary: data,
                company: None,
            });
        }
        let (size, rest) = data.split_first_chunk::<4>().ok_or_else(invalid)?;
        let length = u32::from_le_bytes(*size);
        let (primary, company) = rest.split_at_checked(length as usize).ok_or_else(invalid)?;
        if length > MAX_VALUE
            || company.len() > MAX_VALUE as usize
            || text(company)?.to_lowercase() != self.name.to_lowercase()
        {
            return Err(invalid());
        }
        Ok(Contents {
            primary,
            company: Some(company),
        })
    }

    pub(super) fn with_company(&self, key: &Key, primary: Vec<u8>) -> io::Result<Vec<u8>> {
        if !self.paired() {
            return Ok(primary);
        }
        let Some((REG_SZ, company)) = key.bounded_value(&self.company_field(), MAX_VALUE)? else {
            return Err(invalid());
        };
        let mut data = (primary.len() as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&primary);
        data.extend_from_slice(&company);
        Ok(data)
    }

    pub(super) fn cache_title(&self, bytes: &[u8]) -> io::Result<bool> {
        let label = text(bytes)?;
        let product = self.product().ok_or_else(invalid)?;
        let stem = self
            .file
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        Ok(rules::clean_text(&label)
            && (label.to_lowercase() == product.to_lowercase()
                || label.to_lowercase() == stem.to_lowercase()))
    }

    // A new or unexpected sibling for this exact .exe must prevent the
    // operation. Other programs' cache entries are never modified or copied.
    pub(super) fn cache_layout(&self, key: &Key) -> io::Result<()> {
        let prefix = format!("{}.", self.file.display()).to_lowercase();
        let title = self.title_field();
        let publisher = self.company_field();
        for i in 0..50_000 {
            let Some(name) = key.name(i, true)? else {
                return Ok(());
            };
            if name.to_lowercase().starts_with(&prefix)
                && name != title
                && !(self.paired() && name == publisher)
            {
                return Err(invalid());
            }
        }
        Err(invalid())
    }
}
