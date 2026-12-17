use super::{corpus_bloom_hashes, pack_word_u128, CORPUS_BLOOM_BITS, CORPUS_BLOOM_WORDS};
use memmap2::Mmap;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub(super) type Fingerprint = [u8; 32];

const MAGIC: &[u8; 8] = b"VTRLCORP";
pub(super) const VERSION: u32 = 4;
const SOURCE_END: usize = 48;
const CHECKSUM_END: usize = SOURCE_END + 32;
const SECTION_COUNT: usize = Section::CoverageSyllables as usize + 1;
const HEADER_LEN: usize = CHECKSUM_END + 4 * SECTION_COUNT;
const BUCKET_ROW: usize = 12;
const WORD_ROW: usize = 20;
pub(super) const CHAR_VALUE: usize = 10;
pub(super) const WEIGHTED_VALUE: usize = 12;

#[derive(Clone, Copy)]
pub(super) enum Section {
    Strings,
    StringOffsets,
    Syllables,
    Bloom,
    Chars,
    CharValues,
    Words,
    WordSyllables,
    Readings,
    ReadingValues,
    Initials,
    InitialValues,
    Abbreviations,
    AbbreviationValues,
    Continuations,
    ContinuationValues,
    Idioms,
    CoverageWords,
    CoverageReadings,
    CoverageSyllables,
}

use Section::*;

// Two bytes for the missing position and two per retained syllable.
pub(super) fn idiom_keys(ids: [u16; 4]) -> [u64; 4] {
    std::array::from_fn(|skip| {
        let mut key = skip as u64;
        for (i, &id) in ids.iter().enumerate() {
            if i != skip {
                key = (key << 16) | u64::from(id);
            }
        }
        key
    })
}

pub(crate) struct ReadingEntry<'a> {
    pub word: &'a str,
    pub weight: u64,
    pub coverage_only: bool,
}

pub(super) const MAX_COVERAGE_SYLLABLES: usize = 32;

// Both directional indexes share length-prefixed little-endian syllable IDs.
pub(super) fn coverage_key(pool: &[u8], offset: u32) -> &[u8] {
    pool.get(offset as usize..)
        .and_then(|tail| {
            let (&len, bytes) = tail.split_first()?;
            bytes.get(..usize::from(len) * 2)
        })
        .unwrap_or_default()
}

pub(super) enum CorpusBacking {
    Owned(Vec<u8>),
    Mmap(Mmap),
}

impl AsRef<[u8]> for CorpusBacking {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Mmap(bytes) => bytes,
        }
    }
}

pub struct RimeDictCorpus {
    backing: CorpusBacking,
    ends: [usize; SECTION_COUNT],
    max_word_chars: usize,
    syllable_ids: std::collections::HashMap<Box<str>, u16>,
}

impl fmt::Debug for RimeDictCorpus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RimeDictCorpus")
            .field("bytes", &self.bytes().len())
            .field("max_word_chars", &self.max_word_chars)
            .finish()
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn checksum(bytes: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(&bytes[..SOURCE_END]);
    // Check the header and section boundaries without faulting in the payload.
    // Interior references are checked on access, including on 32-bit devices.
    hash.update(&bytes[CHECKSUM_END..HEADER_LEN]);
    for field in bytes[CHECKSUM_END..HEADER_LEN].chunks_exact(4) {
        let end = (u32_at(field, 0) as usize).min(bytes.len());
        hash.update(&bytes[end.saturating_sub(32)..end]);
    }
    hash.finalize().into()
}

fn matches_source(bytes: &[u8], fingerprint: Option<&Fingerprint>) -> bool {
    bytes.len() >= SOURCE_END
        && &bytes[..8] == MAGIC
        && u32_at(bytes, 8) == VERSION
        && fingerprint.is_none_or(|expected| &bytes[16..SOURCE_END] == expected)
}

fn find_row<const WIDTH: usize>(rows: &[u8], cmp: impl Fn(&[u8]) -> Ordering) -> Option<&[u8]> {
    let (mut low, mut high) = (0, rows.len() / WIDTH);
    while low < high {
        let mid = low + (high - low) / 2;
        let row = &rows[mid * WIDTH..][..WIDTH];
        match cmp(row) {
            Ordering::Less => low = mid + 1,
            Ordering::Greater => high = mid,
            Ordering::Equal => return Some(row),
        }
    }
    None
}

impl RimeDictCorpus {
    pub(super) fn open(path: &Path, fingerprint: Option<&Fingerprint>) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        if fingerprint.is_some_and(|fp| !Self::file_matches_source(&mut file, fp)) {
            return None;
        }
        // Cache writers publish a new inode via rename and never write or truncate a
        // published inode. Existing readers keep their original read-only mapping.
        let mmap = unsafe { Mmap::map(&file) }.ok()?;
        Self::validate(CorpusBacking::Mmap(mmap), fingerprint)
    }

    pub(super) fn file_matches_source(file: &mut File, fingerprint: &Fingerprint) -> bool {
        let mut header = [0; SOURCE_END];
        file.read_exact(&mut header).is_ok() && matches_source(&header, Some(fingerprint))
    }

    fn validate(backing: CorpusBacking, fingerprint: Option<&Fingerprint>) -> Option<Self> {
        let bytes = backing.as_ref();
        if bytes.len() < HEADER_LEN || !matches_source(bytes, fingerprint) {
            return None;
        }
        let max_word_chars = u32_at(bytes, 12) as usize;
        if !(1..=12).contains(&max_word_chars) {
            return None;
        }
        let mut ends = [0; SECTION_COUNT];
        let mut start = HEADER_LEN;
        for (idx, end) in ends.iter_mut().enumerate() {
            *end = u32_at(bytes, CHECKSUM_END + idx * 4) as usize;
            if *end < start || *end > bytes.len() {
                return None;
            }
            start = *end;
        }
        if start != bytes.len() || checksum(bytes) != bytes[SOURCE_END..CHECKSUM_END] {
            return None;
        }

        let mut corpus = Self {
            backing,
            ends,
            max_word_chars,
            syllable_ids: Default::default(),
        };
        let offsets = corpus.section(StringOffsets);
        if offsets.len() < 4
            || u32_at(offsets, 0) != 0
            || u32_at(offsets, offsets.len() - 4) as usize != corpus.section(Strings).len()
            || corpus.section(Syllables).len() / 4 > usize::from(u16::MAX) + 1
            || corpus.section(Bloom).len() != CORPUS_BLOOM_WORDS * 8
        {
            return None;
        }
        for (table, width) in [
            (StringOffsets, 4),
            (Syllables, 4),
            (Chars, BUCKET_ROW),
            (CharValues, CHAR_VALUE),
            (Words, WORD_ROW),
            (WordSyllables, 2),
            (Readings, BUCKET_ROW),
            (ReadingValues, WEIGHTED_VALUE),
            (Initials, BUCKET_ROW),
            (InitialValues, 4),
            (Abbreviations, BUCKET_ROW),
            (AbbreviationValues, WEIGHTED_VALUE),
            (Continuations, BUCKET_ROW),
            (ContinuationValues, WEIGHTED_VALUE),
            (Idioms, 16),
            (CoverageWords, 8),
            (CoverageReadings, 8),
        ] {
            if corpus.section(table).len() % width != 0 {
                return None;
            }
        }
        corpus.syllable_ids = corpus.index_syllables()?;
        Some(corpus)
    }

    fn index_syllables(&self) -> Option<std::collections::HashMap<Box<str>, u16>> {
        let mut ids = std::collections::HashMap::new();
        for (id, row) in self.section(Syllables).chunks_exact(4).enumerate() {
            let syllable = self.string(u32_at(row, 0));
            if syllable.is_empty() || ids.insert(syllable.into(), id as u16).is_some() {
                return None;
            }
        }
        Some(ids)
    }

    fn bytes(&self) -> &[u8] {
        self.backing.as_ref()
    }

    #[cfg(test)]
    pub(super) fn is_mapped(&self) -> bool {
        matches!(self.backing, CorpusBacking::Mmap(_))
    }

    fn section(&self, section: Section) -> &[u8] {
        let idx = section as usize;
        let start = if idx == 0 {
            HEADER_LEN
        } else {
            self.ends[idx - 1]
        };
        &self.bytes()[start..self.ends[idx]]
    }

    fn string(&self, id: u32) -> &str {
        let offsets = self.section(StringOffsets);
        if (id as usize) >= (offsets.len() / 4).saturating_sub(1) {
            return "";
        }
        let index = id as usize * 4;
        let start = u32_at(offsets, index) as usize;
        let end = u32_at(offsets, index + 4) as usize;
        self.section(Strings)
            .get(start..end)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }

    fn syllable(&self, id: u16) -> &str {
        let index = usize::from(id) * 4;
        self.section(Syllables)
            .get(index..index + 4)
            .map_or("", |row| self.string(u32_at(row, 0)))
    }

    fn bucket(&self, section: Section, row: Option<&[u8]>, width: usize) -> &[u8] {
        let Some(row) = row else { return &[] };
        let data = self.section(section);
        let start = u32_at(row, 4) as usize;
        let len = u32_at(row, 8) as usize;
        let limit = match section {
            ReadingValues => 120,
            InitialValues => 128,
            AbbreviationValues => 16,
            ContinuationValues => 24,
            _ => usize::MAX,
        };
        if len > limit || start > data.len() / width || len > data.len() / width - start {
            return &[];
        }
        &data[start * width..(start + len) * width]
    }

    fn keyed_row<const WIDTH: usize>(&self, section: Section, key: &str) -> Option<&[u8]> {
        find_row::<WIDTH>(self.section(section), |row| {
            self.string(u32_at(row, 0)).cmp(key)
        })
    }

    fn weighted_bucket(
        &self,
        keys: Section,
        values: Section,
        key: &str,
    ) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        let row = self.keyed_row::<BUCKET_ROW>(keys, key);
        self.bucket(values, row, WEIGHTED_VALUE)
            .chunks_exact(WEIGHTED_VALUE)
            .map(|entry| (self.string(u32_at(entry, 0)), u64_at(entry, 4)))
    }

    #[cfg(test)]
    pub(crate) fn character_keys(&self) -> impl Iterator<Item = char> + '_ {
        self.section(Chars)
            .chunks_exact(BUCKET_ROW)
            .map(|row| char::from_u32(u32_at(row, 0)).unwrap())
    }

    #[cfg(test)]
    pub(crate) fn word_weights(&self) -> impl Iterator<Item = (&str, u64)> {
        self.section(Words)
            .chunks_exact(WORD_ROW)
            .map(|row| (self.string(u32_at(row, 0)), u64_at(row, 12)))
            .chain(
                self.section(CoverageWords)
                    .chunks_exact(8)
                    .map(|row| (self.string(u32_at(row, 0)), 1)),
            )
    }

    #[cfg(test)]
    pub(crate) fn continuation_bucket_lengths(&self) -> impl Iterator<Item = usize> + '_ {
        self.section(Continuations)
            .chunks_exact(BUCKET_ROW)
            .map(|row| u32_at(row, 8) as usize)
    }

    pub fn max_word_chars(&self) -> usize {
        self.max_word_chars
    }

    pub fn char_readings(&self, ch: char) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        let row =
            find_row::<BUCKET_ROW>(self.section(Chars), |row| u32_at(row, 0).cmp(&(ch as u32)));
        self.bucket(CharValues, row, CHAR_VALUE)
            .chunks_exact(CHAR_VALUE)
            .map(|entry| (self.syllable(u16_at(entry, 0)), u64_at(entry, 2)))
    }

    pub fn word_reading(
        &self,
        word: &str,
    ) -> Option<(impl ExactSizeIterator<Item = &str> + Clone, u64)> {
        let (bytes, weight) = if let Some(row) = self.keyed_row::<WORD_ROW>(Words, word) {
            (self.bucket(WordSyllables, Some(row), 2), u64_at(row, 12))
        } else {
            let row = self.keyed_row::<8>(CoverageWords, word)?;
            (self.coverage_key(u32_at(row, 4)), 1)
        };
        let syllables = bytes
            .chunks_exact(2)
            .map(|entry| self.syllable(u16_at(entry, 0)));
        Some((syllables, weight))
    }

    pub fn word_weight(&self, word: &str) -> Option<u64> {
        self.keyed_row::<WORD_ROW>(Words, word)
            .map(|row| u64_at(row, 12))
            .or_else(|| self.keyed_row::<8>(CoverageWords, word).map(|_| 1))
    }

    fn coverage_key(&self, offset: u32) -> &[u8] {
        coverage_key(self.section(CoverageSyllables), offset)
    }

    fn coverage_matches(&self, reading: &str) -> &[u8] {
        let rows = self.section(CoverageReadings);
        if rows.is_empty() {
            return &[];
        }
        let mut key = [0; 2 * MAX_COVERAGE_SYLLABLES];
        let mut end = 0;
        for syllable in reading.split(' ') {
            let Some(id) = self.syllable_ids.get(syllable) else {
                return &[];
            };
            if end == key.len() {
                return &[];
            }
            key[end..end + 2].copy_from_slice(&id.to_le_bytes());
            end += 2;
        }
        let key = &key[..end];
        let (mut lo, mut hi) = (0, rows.len() / 8);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.coverage_key(u32_at(rows, mid * 8)) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let tail = &rows[lo * 8..];
        let count = tail
            .chunks_exact(8)
            .take(120)
            .take_while(|row| self.coverage_key(u32_at(row, 0)) == key)
            .count();
        &tail[..count * 8]
    }

    pub(crate) fn core_words(
        &self,
        reading: &str,
    ) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        self.weighted_bucket(Readings, ReadingValues, reading)
    }

    pub(crate) fn reading_entries(
        &self,
        reading: &str,
    ) -> impl ExactSizeIterator<Item = ReadingEntry<'_>> + Clone {
        let row = self.keyed_row::<BUCKET_ROW>(Readings, reading);
        let core = self.bucket(ReadingValues, row, WEIGHTED_VALUE);
        let n = core.len() / WEIGHTED_VALUE;
        let coverage = self.coverage_matches(reading);
        let limit: usize = if reading.contains(' ') { 48 } else { 120 };
        let extra = (coverage.len() / 8).min(limit.saturating_sub(n));
        (0..n + extra).map(move |i| {
            if i < n {
                let offset = i * WEIGHTED_VALUE;
                ReadingEntry {
                    word: self.string(u32_at(core, offset)),
                    weight: u64_at(core, offset + 4),
                    coverage_only: false,
                }
            } else {
                ReadingEntry {
                    word: self.string(u32_at(coverage, (i - n) * 8 + 4)),
                    weight: 1,
                    coverage_only: true,
                }
            }
        })
    }

    pub fn spaced_pinyin_words(
        &self,
        reading: &str,
    ) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        self.reading_entries(reading)
            .map(|entry| (entry.word, entry.weight))
    }

    pub(crate) fn visit_idioms(
        &self,
        syllables: &[&str; 4],
        mut visit: impl FnMut(&str, &str, u64),
    ) {
        let ids = syllables.map(|s| self.syllable_ids.get(s).copied().unwrap_or(u16::MAX));
        let rows = self.section(Idioms);
        for key in idiom_keys(ids) {
            let (mut lo, mut hi) = (0, rows.len() / 16);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if u64_at(rows, mid * 16) < key {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            for row in rows[lo * 16..].chunks_exact(16) {
                if u64_at(row, 0) != key {
                    break;
                }
                let reading = self.string(u32_at(row, 8));
                let word = self.string(u32_at(row, 12));
                if let Some((_, weight)) = self.core_words(reading).find(|&(w, _)| w == word) {
                    visit(reading, word, weight);
                }
            }
        }
    }

    pub fn initial_readings(&self, initials: &str) -> impl ExactSizeIterator<Item = &str> + Clone {
        let row = self.keyed_row::<BUCKET_ROW>(Initials, initials);
        self.bucket(InitialValues, row, 4)
            .chunks_exact(4)
            .map(|entry| self.string(u32_at(entry, 0)))
    }

    pub fn abbreviations(
        &self,
        initials: &str,
    ) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        self.weighted_bucket(Abbreviations, AbbreviationValues, initials)
    }

    pub fn continuations(
        &self,
        prefix: &str,
    ) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone {
        self.weighted_bucket(Continuations, ContinuationValues, prefix)
    }

    pub fn may_contain_chars(&self, chars: &[char]) -> bool {
        if chars.is_empty() {
            return false;
        }
        let Some(key) = pack_word_u128(chars) else {
            return true;
        };
        let (h1, h2) = corpus_bloom_hashes(key);
        let bloom = self.section(Bloom);
        (0..4u64).all(|probe| {
            let bit = h1.wrapping_add(probe.wrapping_mul(h2)) & (CORPUS_BLOOM_BITS - 1);
            u64_at(bloom, (bit >> 6) as usize * 8) & (1u64 << (bit & 63)) != 0
        })
    }

    pub fn lookup_word_chars(&self, chars: &[char]) -> Option<u64> {
        if !self.may_contain_chars(chars) {
            return None;
        }
        if chars.len() <= 12 {
            let mut buffer = [0; 48];
            let mut end = 0;
            for &ch in chars {
                end += ch.encode_utf8(&mut buffer[end..]).len();
            }
            // encode_utf8 writes whole UTF-8 scalars.
            return self.word_weight(unsafe { std::str::from_utf8_unchecked(&buffer[..end]) });
        }
        self.word_weight(&chars.iter().collect::<String>())
    }

    pub fn lookup_joined_str(&self, first: &str, second: &str) -> Option<u64> {
        let total = first.len() + second.len();
        if total == 0 {
            return None;
        }
        if total <= 64 {
            let mut buffer = [0; 64];
            buffer[..first.len()].copy_from_slice(first.as_bytes());
            buffer[first.len()..total].copy_from_slice(second.as_bytes());
            // Both inputs end on UTF-8 scalar boundaries.
            let word = unsafe { std::str::from_utf8_unchecked(&buffer[..total]) };
            let mut chars = ['\0'; 6];
            let mut count = 0;
            for ch in word.chars().take(chars.len()) {
                chars[count] = ch;
                count += 1;
            }
            return (count > 5 || self.may_contain_chars(&chars[..count]))
                .then(|| self.word_weight(word))
                .flatten();
        }
        self.word_weight(&format!("{first}{second}"))
    }
}

// The header stores the source fingerprint, checksum, and each section's end
// offset. Tables follow in Section order. String IDs index adjacent offsets in
// the UTF-8 pool. Bucket rows hold a key ID, first value index, and value count.
pub(super) struct CorpusWriter {
    sections: [Vec<u8>; SECTION_COUNT],
}

impl CorpusWriter {
    pub(super) fn new() -> Self {
        let mut sections = std::array::from_fn(|_| Vec::new());
        sections[StringOffsets as usize] = 0u32.to_le_bytes().to_vec();
        Self { sections }
    }

    pub(super) fn section(&mut self, section: Section) -> &mut Vec<u8> {
        &mut self.sections[section as usize]
    }

    pub(super) fn string(&mut self, text: &str) -> u32 {
        debug_assert!(!text.is_empty());
        let pool = self.section(Strings);
        pool.extend_from_slice(text.as_bytes());
        let end = as_u32(pool.len());
        let offsets = self.section(StringOffsets);
        let id = as_u32(offsets.len() / 4 - 1);
        offsets.extend_from_slice(&end.to_le_bytes());
        id
    }

    pub(super) fn row(&mut self, section: Section, key: u32, start: usize, len: usize) {
        let rows = self.section(section);
        for value in [key, as_u32(start), as_u32(len)] {
            rows.extend_from_slice(&value.to_le_bytes());
        }
    }

    pub(super) fn weighted(&mut self, section: Section, value: u32, weight: u64) {
        let entries = self.section(section);
        entries.extend_from_slice(&value.to_le_bytes());
        entries.extend_from_slice(&weight.to_le_bytes());
    }

    pub(super) fn finish(self, fingerprint: &Fingerprint, max_word_chars: usize) -> RimeDictCorpus {
        let total = HEADER_LEN + self.sections.iter().map(Vec::len).sum::<usize>();
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&as_u32(max_word_chars).to_le_bytes());
        bytes.extend_from_slice(fingerprint);
        bytes.resize(HEADER_LEN, 0);
        for (idx, section) in self.sections.into_iter().enumerate() {
            bytes.extend_from_slice(&section);
            let end = as_u32(bytes.len());
            let field = CHECKSUM_END + idx * 4;
            bytes[field..field + 4].copy_from_slice(&end.to_le_bytes());
        }
        let digest = checksum(&bytes);
        bytes[SOURCE_END..CHECKSUM_END].copy_from_slice(&digest);
        RimeDictCorpus::validate(CorpusBacking::Owned(bytes), Some(fingerprint))
            .expect("valid compiled corpus")
    }
}

impl RimeDictCorpus {
    pub(super) fn write_atomic(&self, path: &Path) -> io::Result<()> {
        use std::io::Write;
        let dir = path.parent().unwrap();
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
        let mut nonce = [0u8; 8];
        getrandom::getrandom(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
        let temporary = path.with_extension(format!("{:016x}.tmp", u64::from_le_bytes(nonce)));
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let result = (|| {
            file.write_all(self.bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result
    }
}

pub(super) fn as_u32(value: usize) -> u32 {
    u32::try_from(value).expect("Rime corpus offset exceeds 32 bits")
}

#[cfg(test)]
pub(super) fn invalid_layouts(valid: &[u8]) -> [Vec<u8>; 3] {
    let mut version = valid.to_vec();
    version[8..12].copy_from_slice(&(VERSION + 1).to_le_bytes());
    let mut offset = valid.to_vec();
    offset[CHECKSUM_END..CHECKSUM_END + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut utf8 = valid.to_vec();
    utf8[HEADER_LEN] = 0xff;
    for bytes in [&mut offset, &mut utf8] {
        let digest = checksum(bytes);
        bytes[SOURCE_END..CHECKSUM_END].copy_from_slice(&digest);
    }
    [version, offset, utf8]
}
