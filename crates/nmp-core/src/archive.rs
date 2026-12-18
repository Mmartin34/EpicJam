//! Minimal ZIP writer for troubleshooting archives (logs, system information).
//!
//! Builds the whole archive in memory: the content is small (text, size-capped log
//! files), and staying pure keeps this module free of I/O like the rest of the crate.
//! Entries are deflated (pure Rust `miniz_oxide`), or stored when that is not smaller.
//! No ZIP64: an entry or the archive above 4 GiB is refused.

use std::fmt;

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_CENTRAL: u32 = 0x0605_4b50;
/// Version 2.0: deflate.
const VERSION_NEEDED: u16 = 20;
/// General purpose flag bit 11: names are UTF-8.
const FLAG_UTF8: u16 = 1 << 11;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;
const DEFLATE_LEVEL: u8 = 6;

/// Why an archive could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    /// An entry or the archive exceeds the 4 GiB / 65535 entries of plain ZIP.
    TooLarge,
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("archive too large"),
        }
    }
}

impl std::error::Error for ArchiveError {}

/// A UTC calendar date and time (archive timestamps, report file names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl DateTime {
    /// From seconds since the Unix epoch (UTC).
    pub fn from_unix(secs: u64) -> Self {
        let days = (secs / 86_400) as i64;
        let rem = secs % 86_400;
        // Howard Hinnant's civil_from_days.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
        let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
        Self {
            year,
            month,
            day,
            hour: (rem / 3600) as u8,
            minute: (rem / 60 % 60) as u8,
            second: (rem % 60) as u8,
        }
    }

    /// `20261218-192451`: sortable, safe in file names.
    pub fn compact(&self) -> String {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// MS-DOS (date, time) of ZIP headers; clamped to its 1980..2107 range.
    fn dos(&self) -> (u16, u16) {
        let year = (self.year.clamp(1980, 2107) - 1980) as u16;
        let date = year << 9 | u16::from(self.month) << 5 | u16::from(self.day);
        let time =
            u16::from(self.hour) << 11 | u16::from(self.minute) << 5 | u16::from(self.second / 2);
        (date, time)
    }
}

impl fmt::Display for DateTime {
    /// `2026-12-18 19:24:51 UTC`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 (IEEE), as stored in ZIP headers.
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}

/// Builds a ZIP archive in memory.
pub struct ZipWriter {
    out: Vec<u8>,
    central: Vec<u8>,
    entries: u16,
    date: u16,
    time: u16,
}

impl ZipWriter {
    /// Every entry gets the `modified` timestamp.
    pub fn new(modified: DateTime) -> Self {
        let (date, time) = modified.dos();
        Self {
            out: Vec::new(),
            central: Vec::new(),
            entries: 0,
            date,
            time,
        }
    }

    /// Adds a file. `name` is a relative path with `/` separators; anything that
    /// could escape the extraction folder (`..`, leading `/`, `\`) is neutralised.
    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<(), ArchiveError> {
        let name = safe_name(name);
        let deflated = miniz_oxide::deflate::compress_to_vec(data, DEFLATE_LEVEL);
        let (method, body) = if deflated.len() < data.len() {
            (METHOD_DEFLATED, deflated.as_slice())
        } else {
            (METHOD_STORED, data)
        };
        let size = u32::try_from(data.len()).map_err(|_| ArchiveError::TooLarge)?;
        let csize = u32::try_from(body.len()).map_err(|_| ArchiveError::TooLarge)?;
        let offset = u32::try_from(self.out.len()).map_err(|_| ArchiveError::TooLarge)?;
        let name_len = u16::try_from(name.len()).map_err(|_| ArchiveError::TooLarge)?;
        self.entries = self.entries.checked_add(1).ok_or(ArchiveError::TooLarge)?;
        let crc = crc32(data);

        let out = &mut self.out;
        put32(out, LOCAL_HEADER);
        put16(out, VERSION_NEEDED);
        put16(out, FLAG_UTF8);
        put16(out, method);
        put16(out, self.time);
        put16(out, self.date);
        put32(out, crc);
        put32(out, csize);
        put32(out, size);
        put16(out, name_len);
        put16(out, 0); // extra field length
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(body);

        let c = &mut self.central;
        put32(c, CENTRAL_HEADER);
        put16(c, VERSION_NEEDED); // made by: MS-DOS, no Unix permissions
        put16(c, VERSION_NEEDED);
        put16(c, FLAG_UTF8);
        put16(c, method);
        put16(c, self.time);
        put16(c, self.date);
        put32(c, crc);
        put32(c, csize);
        put32(c, size);
        put16(c, name_len);
        put16(c, 0); // extra
        put16(c, 0); // comment
        put16(c, 0); // disk
        put16(c, 0); // internal attributes
        put32(c, 0); // external attributes
        put32(c, offset);
        c.extend_from_slice(name.as_bytes());
        Ok(())
    }

    /// Appends the central directory and returns the archive bytes.
    pub fn finish(mut self) -> Result<Vec<u8>, ArchiveError> {
        let offset = u32::try_from(self.out.len()).map_err(|_| ArchiveError::TooLarge)?;
        let size = u32::try_from(self.central.len()).map_err(|_| ArchiveError::TooLarge)?;
        offset.checked_add(size).ok_or(ArchiveError::TooLarge)?;
        self.out.append(&mut self.central);
        let out = &mut self.out;
        put32(out, END_OF_CENTRAL);
        put16(out, 0); // this disk
        put16(out, 0); // disk of the central directory
        put16(out, self.entries);
        put16(out, self.entries);
        put32(out, size);
        put32(out, offset);
        put16(out, 0); // comment length
        Ok(self.out)
    }
}

fn safe_name(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .map(|p| if p == ".." { "_" } else { p })
        .collect();
    if parts.is_empty() {
        "unnamed".to_owned()
    } else {
        parts.join("/")
    }
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    /// Reads the archive back through its central directory: (name, data).
    fn read_back(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        let end = zip.len() - 22;
        assert_eq!(u32_at(zip, end), END_OF_CENTRAL);
        let count = u16_at(zip, end + 10) as usize;
        let mut at = u32_at(zip, end + 16) as usize;
        let mut files = Vec::new();
        for _ in 0..count {
            assert_eq!(u32_at(zip, at), CENTRAL_HEADER);
            let method = u16_at(zip, at + 10);
            let crc = u32_at(zip, at + 16);
            let csize = u32_at(zip, at + 20) as usize;
            let name_len = u16_at(zip, at + 28) as usize;
            let local = u32_at(zip, at + 42) as usize;
            let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
            assert_eq!(u32_at(zip, local), LOCAL_HEADER);
            let start = local + 30 + u16_at(zip, local + 26) as usize;
            let body = &zip[start..start + csize];
            let data = match method {
                METHOD_DEFLATED => miniz_oxide::inflate::decompress_to_vec(body).unwrap(),
                _ => body.to_vec(),
            };
            assert_eq!(crc32(&data), crc, "{name}");
            files.push((name, data));
            at += 46 + name_len;
        }
        files
    }

    #[test]
    fn crc32_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn entries_read_back_compressed_or_stored() {
        let text = "a log line\n".repeat(500);
        let mut noise = vec![0u8; 300];
        let mut x = 0x1234_5678u32;
        for b in &mut noise {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = x as u8;
        }
        let mut zip = ZipWriter::new(DateTime::from_unix(1_800_000_000));
        zip.add("logs/client.log", text.as_bytes()).unwrap();
        zip.add("noise.bin", &noise).unwrap();
        zip.add("empty.txt", b"").unwrap();
        let bytes = zip.finish().unwrap();
        assert!(bytes.len() < text.len(), "text is deflated");
        let files = read_back(&bytes);
        assert_eq!(files[0], ("logs/client.log".into(), text.into_bytes()));
        assert_eq!(files[1], ("noise.bin".into(), noise));
        assert_eq!(files[2], ("empty.txt".into(), Vec::new()));
    }

    #[test]
    fn names_cannot_escape_the_extraction_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "_/_/etc/passwd");
        assert_eq!(safe_name("/abs\\win\\path.txt"), "abs/win/path.txt");
        assert_eq!(safe_name("./"), "unnamed");
    }

    #[test]
    fn unix_time_to_calendar() {
        let t = DateTime::from_unix(0);
        assert_eq!((t.year, t.month, t.day, t.hour), (1970, 1, 1, 0));
        // 2024-02-29 12:34:56 UTC (leap day).
        let t = DateTime::from_unix(1_709_210_096);
        assert_eq!(t.to_string(), "2024-02-29 12:34:56 UTC");
        assert_eq!(t.compact(), "20240229-123456");
    }
}
