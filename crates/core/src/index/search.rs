use rayon::prelude::*;
use regex::{Regex, RegexBuilder};

use crate::index::store::{name_matches_any_exclude, FileEntry, IndexEngine, VolumeIndex};

/// Default maximum number of results for which full paths are lazily resolved.
pub const DEFAULT_SEARCH_LIMIT: usize = 200;

pub const DEFAULT_AUDIO_EXTS: &[&str] = &[
    "aac", "ac3", "aif", "aifc", "aiff", "au", "cda", "dts", "fla", "flac", "it", "m1a", "m2a",
    "m3u", "m4a", "mid", "midi", "mka", "mod", "mp2", "mp3", "mpa", "ogg", "opus", "ra", "rmi",
    "snd", "umx", "voc", "wav", "wma", "xm",
];
pub const DEFAULT_COMPRESSED_EXTS: &[&str] = &[
    "7z", "ace", "arj", "br", "bz2", "cab", "gz", "gzip", "jar", "lz4", "r00", "r01", "r02",
    "rar", "tar", "tgz", "xz", "z", "zip", "zst",
];
pub const DEFAULT_DOCUMENT_EXTS: &[&str] = &[
    "c", "chm", "cpp", "csv", "cxx", "doc", "docm", "docx", "dot", "dotm", "dotx", "epub", "h",
    "hpp", "htm", "html", "hxx", "ini", "java", "js", "json", "log", "lua", "md", "odt", "pdf",
    "php", "potx", "ppam", "ppsm", "ppsx", "pps", "ppt", "pptm", "pptx", "py", "rs", "rtf",
    "sldm", "sldx", "sql", "thmx", "toml", "ts", "tsx", "txt", "vsd", "wpd", "wps", "wri", "xlam",
    "xls", "xlsb", "xlsm", "xlsx", "xltm", "xltx", "xml", "yaml", "yml",
];
pub const DEFAULT_EXECUTABLE_EXTS: &[&str] = &[
    "bat", "cmd", "com", "cpl", "exe", "msi", "msp", "ps1", "scr",
];
pub const DEFAULT_PICTURE_EXTS: &[&str] = &[
    "ani", "arw", "avif", "bmp", "cr2", "dng", "gif", "heic", "heif", "ico", "jpe", "jpeg", "jpg",
    "jxl", "nef", "pcx", "png", "psd", "raw", "svg", "tga", "tif", "tiff", "webp", "wmf",
];
pub const DEFAULT_VIDEO_EXTS: &[&str] = &[
    "3g2", "3gp", "3gp2", "3gpp", "amr", "amv", "asf", "avi", "bdmv", "bik", "d2v", "divx", "drc",
    "dsa", "dsm", "dss", "dsv", "evo", "f4v", "flc", "fli", "flic", "flv", "hdmov", "ifo", "ivf",
    "m1v", "m2p", "m2t", "m2ts", "m2v", "m4b", "m4p", "m4v", "mkv", "mov", "mp2v", "mp4", "mp4v",
    "mpe", "mpeg", "mpg", "mpls", "mpv2", "mpv4", "mts", "ogm", "ogv", "pss", "pva", "qt", "ram",
    "ratdvd", "rm", "rmm", "rmvb", "roq", "rpm", "smil", "smk", "swf", "tp", "tpr", "ts", "vob",
    "vp6", "webm", "wm", "wmp", "wmv",
];

/// Configurable extension sets for each built-in category filter and search macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryExtensions {
    pub audio: Vec<String>,
    pub compressed: Vec<String>,
    pub document: Vec<String>,
    pub executable: Vec<String>,
    pub picture: Vec<String>,
    pub video: Vec<String>,
}

impl Default for CategoryExtensions {
    fn default() -> Self {
        let to_vec = |slice: &[&str]| {
            let mut v: Vec<String> = slice.iter().map(|&s| s.to_owned()).collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        Self {
            audio: to_vec(DEFAULT_AUDIO_EXTS),
            compressed: to_vec(DEFAULT_COMPRESSED_EXTS),
            document: to_vec(DEFAULT_DOCUMENT_EXTS),
            executable: to_vec(DEFAULT_EXECUTABLE_EXTS),
            picture: to_vec(DEFAULT_PICTURE_EXTS),
            video: to_vec(DEFAULT_VIDEO_EXTS),
        }
    }
}

impl CategoryExtensions {
    /// Parses a semicolon/comma/space-separated extension string like `"png;jpg;jxl"`.
    pub fn parse_list(raw: &str) -> Vec<String> {
        raw.split([';', ',', ' ', '\t'])
            .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// Entry kind filter parsed from `folder:` or `file:` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindFilter {
    #[default]
    Any,
    FolderOnly,
    FileOnly,
}

/// High-level Everything filter category (matches the UI filter dropdown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterCategory {
    #[default]
    All,
    Audio,
    Compressed,
    Document,
    Executable,
    Folder,
    Picture,
    Video,
}

impl FilterCategory {
    pub fn from_str_opt(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "audio" => Self::Audio,
            "compressed" | "archive" | "zip" => Self::Compressed,
            "document" | "doc" => Self::Document,
            "executable" | "exe" => Self::Executable,
            "folder" | "folders" => Self::Folder,
            "picture" | "pic" | "image" => Self::Picture,
            "video" => Self::Video,
            _ => Self::All,
        }
    }

    fn matches(&self, entry: &FileEntry, name: &str, exts: &CategoryExtensions) -> bool {
        match self {
            Self::All => true,
            Self::Folder => entry.is_dir(),
            Self::Audio => has_ext_in(entry, name, &exts.audio),
            Self::Compressed => has_ext_in(entry, name, &exts.compressed),
            Self::Document => has_ext_in(entry, name, &exts.document),
            Self::Executable => has_ext_in(entry, name, &exts.executable),
            Self::Picture => has_ext_in(entry, name, &exts.picture),
            Self::Video => has_ext_in(entry, name, &exts.video),
        }
    }
}

/// Runtime search options mirroring Everything's Search menu toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchOptions {
    pub match_case: bool,
    pub match_whole_word: bool,
    pub match_path: bool,
    pub match_diacritics: bool,
    pub use_regex: bool,
    pub category: FilterCategory,
    /// Optional drive letter filter (`None` = all indexed drives, `Some('C')` = only `C:`).
    pub drive_filter: Option<char>,
}

#[derive(Debug, Clone)]
enum Matcher {
    Substring {
        raw: String,
        lower: String,
        folded: String,
        match_case: bool,
        whole_word: bool,
        match_path: bool,
        match_diacritics: bool,
    },
    Wildcard {
        pattern: String,
        match_case: bool,
        match_path: bool,
        match_diacritics: bool,
    },
    Regex {
        regex: Regex,
        match_path: bool,
    },
    Extensions(Vec<String>),
    Category(FilterCategory),
    Kind(KindFilter),
    Drive(char),
    StartsWith {
        value: String,
        match_case: bool,
        match_diacritics: bool,
    },
    EndsWith {
        value: String,
        match_case: bool,
        match_diacritics: bool,
    },
    NameLen(usize),
}

#[derive(Debug, Clone)]
struct Atom {
    negated: bool,
    matcher: Matcher,
}

/// OR-separated branches of AND-combined atoms (Disjunctive Normal Form).
#[derive(Debug, Clone)]
pub struct SearchQuery {
    branches: Vec<Vec<Atom>>,
    category: FilterCategory,
    primary_term: Option<String>,
}

impl SearchQuery {
    /// Parses a raw Everything-style query string using default [`SearchOptions`].
    pub fn parse(raw: &str) -> Self {
        Self::parse_with_options(raw, SearchOptions::default())
    }

    /// Parses a raw Everything-style query string with explicit [`SearchOptions`].
    ///
    /// Supports:
    /// - Space = AND, `|` = OR, `!` = NOT, `"quoted phrase"`
    /// - Wildcards `*` and `?`
    /// - `regex:<pattern>` (or `options.use_regex`)
    /// - Modifiers: `ext:a;b`, `folder:`, `file:`, `audio:`, `video:`, `pic:`, `doc:`, `zip:`, `exe:`,
    ///   `case:`, `ww:`/`wholeword:`, `path:`, `startwith:`, `endwith:`, `len:`, drive filter `c:`
    pub fn parse_with_options(raw: &str, options: SearchOptions) -> Self {
        let tokens = tokenize_query(raw);
        let mut branches: Vec<Vec<Atom>> = vec![Vec::new()];
        let mut primary_term: Option<String> = None;

        for token in tokens {
            if token == "|" {
                if !branches.last().is_some_and(|b| b.is_empty()) {
                    branches.push(Vec::new());
                }
                continue;
            }

            let (negated, body) = if let Some(rest) = token.strip_prefix('!') {
                if rest.is_empty() {
                    continue;
                }
                (true, rest)
            } else {
                (false, token.as_str())
            };

            let atoms = parse_token_atoms(body, negated, options, &mut primary_term);
            if let Some(branch) = branches.last_mut() {
                branch.extend(atoms);
            }
        }

        branches.retain(|b| !b.is_empty());

        // When `content:` is used without an explicit extension/category filter, pre-filter
        // NTFS candidates to text/code files only so system DLLs/folders don't crowd out results.
        if !parse_content_filters(raw).is_empty() {
            // Must stay sorted lowercase for `has_ext_in` binary search.
            const TEXT_EXTS: &[&str] = &[
                "bat", "c", "cfg", "cmd", "conf", "cpp", "css", "csv", "env", "go", "h", "hpp",
                "htm", "html", "ini", "java", "js", "json", "jsx", "log", "md", "ps1", "py", "rs",
                "scss", "sh", "sql", "toml", "ts", "tsx", "txt", "xml", "yaml", "yml",
            ];
            let has_ext_or_cat = options.category != FilterCategory::All
                || branches.iter().any(|b| {
                    b.iter().any(|a| {
                        matches!(a.matcher, Matcher::Extensions(_) | Matcher::Category(_))
                    })
                });
            if branches.is_empty() {
                branches.push(Vec::new());
            }
            for branch in &mut branches {
                branch.push(Atom {
                    negated: false,
                    matcher: Matcher::Kind(KindFilter::FileOnly),
                });
                if !has_ext_or_cat {
                    branch.push(Atom {
                        negated: false,
                        matcher: Matcher::Extensions(
                            TEXT_EXTS.iter().map(|&s| s.to_owned()).collect(),
                        ),
                    });
                }
            }
        }

        Self {
            branches,
            category: options.category,
            primary_term,
        }
    }

    /// Evaluates `entry` against this query, returning `Some(rank)` on match
    /// (`0` = exact/stem match, `1` = prefix match, `2` = general match).
    pub fn match_rank(
        &self,
        vol: &VolumeIndex,
        entry_idx: u32,
        entry: &FileEntry,
        name: &str,
        exts: &CategoryExtensions,
    ) -> Option<u8> {
        if !self.category.matches(entry, name, exts) {
            return None;
        }

        if self.branches.is_empty() {
            return Some(2);
        }

        let mut cached_path: Option<String> = None;
        let matched = self.branches.iter().any(|branch| {
            branch
                .iter()
                .all(|atom| eval_atom(atom, vol, entry_idx, entry, name, exts, &mut cached_path))
        });

        if !matched {
            return None;
        }

        let Some(ref primary) = self.primary_term else {
            return Some(2);
        };

        if entry.is_ascii() && primary.is_ascii() {
            let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
            if name.eq_ignore_ascii_case(primary) || stem.eq_ignore_ascii_case(primary) {
                Some(0)
            } else if starts_with_ascii_case_insensitive(name.as_bytes(), primary.as_bytes()) {
                Some(1)
            } else if contains_ascii_case_insensitive(name.as_bytes(), primary.as_bytes()) {
                Some(2)
            } else {
                Some(3)
            }
        } else {
            let lower_name = name.to_lowercase();
            let lower_stem = lower_name
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(&lower_name);
            if lower_name == *primary || lower_stem == *primary {
                Some(0)
            } else if lower_name.starts_with(primary) {
                Some(1)
            } else if lower_name.contains(primary) || fold_diacritics(&lower_name).contains(&fold_diacritics(primary)) {
                Some(2)
            } else {
                Some(3)
            }
        }
    }
}

/// Splits input on whitespace while respecting `"quoted phrases"` and standalone `|`.
fn tokenize_query(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            '|' if !in_quotes => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push("|".to_owned());
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn parse_token_atoms(
    mut body: &str,
    negated: bool,
    options: SearchOptions,
    primary_term: &mut Option<String>,
) -> Vec<Atom> {
    let mut match_case = options.match_case;
    let mut whole_word = options.match_whole_word;
    let mut match_path = options.match_path;
    let mut match_diacritics = options.match_diacritics;
    let mut force_regex = options.use_regex;
    let mut out = Vec::new();

    // Peel off chained Everything modifiers like `case:path:foo` or `folder:src`.
    loop {
        let lower = body.to_lowercase();
        if let Some(rest) = strip_prefix_ci(body, &lower, "case:") {
            match_case = true;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "nocase:") {
            match_case = false;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "diacritics:") {
            match_diacritics = true;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "nodiacritics:") {
            match_diacritics = false;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "ww:") {
            whole_word = true;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "wholeword:") {
            whole_word = true;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "path:") {
            match_path = true;
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "regex:") {
            force_regex = true;
            body = rest;
            break;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "folder:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Kind(KindFilter::FolderOnly),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "file:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Kind(KindFilter::FileOnly),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "audio:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Audio),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "video:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Video),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "pic:")
            .or_else(|| strip_prefix_ci(body, &lower, "image:"))
        {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Picture),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "doc:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Document),
            });
            body = rest;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "zip:")
            .or_else(|| strip_prefix_ci(body, &lower, "archive:"))
        {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Compressed),
            });
            body = rest;
        } else if strip_prefix_ci(body, &lower, "size:").is_some() {
            if !negated {
                out.push(Atom {
                    negated: false,
                    matcher: Matcher::Kind(KindFilter::FileOnly),
                });
            }
            return out;
        } else if strip_prefix_ci(body, &lower, "dm:")
            .or_else(|| strip_prefix_ci(body, &lower, "datemodified:"))
            .or_else(|| strip_prefix_ci(body, &lower, "content:"))
            .or_else(|| strip_prefix_ci(body, &lower, "sort:"))
            .is_some()
        {
            return out;
        } else if let Some(rest) = strip_prefix_ci(body, &lower, "exe:") {
            out.push(Atom {
                negated,
                matcher: Matcher::Category(FilterCategory::Executable),
            });
            body = rest;
        } else if let Some(ext_list) = strip_prefix_ci(body, &lower, "ext:") {
            let exts: Vec<String> = ext_list
                .split(';')
                .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect();
            if !exts.is_empty() {
                out.push(Atom {
                    negated,
                    matcher: Matcher::Extensions(exts),
                });
            }
            return out;
        } else if let Some(prefix) = strip_prefix_ci(body, &lower, "startwith:") {
            if !prefix.is_empty() {
                let value = normalize_needle(prefix, match_case, match_diacritics);
                out.push(Atom {
                    negated,
                    matcher: Matcher::StartsWith {
                        value,
                        match_case,
                        match_diacritics,
                    },
                });
            }
            return out;
        } else if let Some(suffix) = strip_prefix_ci(body, &lower, "endwith:") {
            if !suffix.is_empty() {
                let value = normalize_needle(suffix, match_case, match_diacritics);
                out.push(Atom {
                    negated,
                    matcher: Matcher::EndsWith {
                        value,
                        match_case,
                        match_diacritics,
                    },
                });
            }
            return out;
        } else if let Some(len_str) = strip_prefix_ci(body, &lower, "len:") {
            if let Ok(n) = len_str.parse::<usize>() {
                out.push(Atom {
                    negated,
                    matcher: Matcher::NameLen(n),
                });
            }
            return out;
        } else {
            break;
        }
    }

    if body.is_empty() {
        return out;
    }

    // Drive filter shorthand: `c:` or `d:\`
    let bytes = body.as_bytes();
    if (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
    {
        out.push(Atom {
            negated,
            matcher: Matcher::Drive((bytes[0] as char).to_ascii_uppercase()),
        });
        return out;
    }

    // Path separator in non-regex token automatically enables path matching (like Everything).
    if !force_regex && (body.contains('\\') || body.contains('/')) {
        match_path = true;
    }

    if !negated && primary_term.is_none() && !force_regex && !body.contains('*') && !body.contains('?')
    {
        *primary_term = Some(body.to_lowercase());
    }

    if force_regex {
        if let Ok(regex) = RegexBuilder::new(body)
            .case_insensitive(!match_case)
            .build()
        {
            out.push(Atom {
                negated,
                matcher: Matcher::Regex { regex, match_path },
            });
        }
    } else if body.contains('*') || body.contains('?') {
        let normalized = body.replace('/', "\\");
        let pattern = normalize_needle(&normalized, match_case, match_diacritics);
        out.push(Atom {
            negated,
            matcher: Matcher::Wildcard {
                pattern,
                match_case,
                match_path,
                match_diacritics,
            },
        });
    } else {
        let normalized = body.replace('/', "\\");
        let lower = normalized.to_lowercase();
        let folded = fold_diacritics(&lower);
        out.push(Atom {
            negated,
            matcher: Matcher::Substring {
                raw: normalized,
                lower,
                folded,
                match_case,
                whole_word,
                match_path,
                match_diacritics,
            },
        });
    }

    out
}

fn strip_prefix_ci<'a>(orig: &'a str, lower: &str, prefix: &str) -> Option<&'a str> {
    if lower.starts_with(prefix) {
        Some(&orig[prefix.len()..])
    } else {
        None
    }
}

fn eval_atom(
    atom: &Atom,
    vol: &VolumeIndex,
    entry_idx: u32,
    entry: &FileEntry,
    name: &str,
    exts: &CategoryExtensions,
    cached_path: &mut Option<String>,
) -> bool {
    let matched = match &atom.matcher {
        Matcher::Kind(KindFilter::Any) => true,
        Matcher::Kind(KindFilter::FolderOnly) => entry.is_dir(),
        Matcher::Kind(KindFilter::FileOnly) => !entry.is_dir(),
        Matcher::Category(cat) => cat.matches(entry, name, exts),
        Matcher::Drive(drive) => vol.drive == *drive,
        Matcher::Extensions(exts) => {
            if entry.is_dir() {
                false
            } else if let Some((_, ext)) = name.rsplit_once('.') {
                !ext.is_empty() && exts.iter().any(|wanted| ext.eq_ignore_ascii_case(wanted))
            } else {
                false
            }
        }
        Matcher::StartsWith {
            value,
            match_case,
            match_diacritics,
        } => {
            if *match_case && *match_diacritics {
                name.starts_with(value)
            } else if name.is_ascii() && value.is_ascii() {
                if *match_case {
                    name.starts_with(value)
                } else {
                    starts_with_ascii_case_insensitive(name.as_bytes(), value.as_bytes())
                }
            } else {
                normalize_needle(name, *match_case, *match_diacritics).starts_with(value)
            }
        }
        Matcher::EndsWith {
            value,
            match_case,
            match_diacritics,
        } => {
            if *match_case && *match_diacritics {
                name.ends_with(value)
            } else if name.is_ascii() && value.is_ascii() {
                if *match_case {
                    name.ends_with(value)
                } else {
                    ends_with_ascii_case_insensitive(name.as_bytes(), value.as_bytes())
                }
            } else {
                normalize_needle(name, *match_case, *match_diacritics).ends_with(value)
            }
        }
        Matcher::NameLen(expected) => name.chars().count() == *expected,
        Matcher::Substring {
            raw,
            lower,
            folded,
            match_case,
            whole_word,
            match_path,
            match_diacritics,
        } => {
            let target = resolve_target(vol, entry_idx, name, *match_path, cached_path);
            let Some(haystack) = target else {
                return atom.negated;
            };
            let needle: &str = if *match_case {
                raw.as_str()
            } else if *match_diacritics {
                lower.as_str()
            } else {
                folded.as_str()
            };

            let hay_is_ascii = if *match_path {
                haystack.is_ascii()
            } else {
                entry.is_ascii()
            };
            if *whole_word {
                if hay_is_ascii {
                    contains_whole_word(haystack, needle, *match_case)
                } else {
                    let norm_hay = normalize_needle(haystack, *match_case, *match_diacritics);
                    contains_whole_word(&norm_hay, needle, true)
                }
            } else if hay_is_ascii {
                if *match_case {
                    haystack.contains(needle)
                } else if needle.is_ascii() {
                    contains_ascii_case_insensitive(haystack.as_bytes(), needle.as_bytes())
                        || (!*match_path
                            && is_acronym_candidate(needle)
                            && matches_word_boundary_acronym(haystack.as_bytes(), needle.as_bytes()))
                } else {
                    false
                }
            } else if *match_case && *match_diacritics {
                haystack.contains(raw.as_str())
            } else {
                let norm_hay = normalize_needle(haystack, *match_case, *match_diacritics);
                norm_hay.contains(needle)
                    || (!*match_case
                        && !*match_path
                        && is_acronym_candidate(needle)
                        && matches_word_boundary_acronym(norm_hay.as_bytes(), needle.as_bytes()))
            }
        }
        Matcher::Wildcard {
            pattern,
            match_case,
            match_path,
            match_diacritics,
        } => {
            let target = resolve_target(vol, entry_idx, name, *match_path, cached_path);
            let Some(haystack) = target else {
                return atom.negated;
            };
            if *match_case && *match_diacritics {
                wildcard_match(pattern, haystack)
            } else if haystack.is_ascii() && pattern.is_ascii() {
                if *match_case {
                    wildcard_match_bytes(pattern.as_bytes(), haystack.as_bytes(), true)
                } else {
                    wildcard_match_bytes(pattern.as_bytes(), haystack.as_bytes(), false)
                }
            } else {
                wildcard_match(pattern, &normalize_needle(haystack, *match_case, *match_diacritics))
            }
        }
        Matcher::Regex { regex, match_path } => {
            let target = resolve_target(vol, entry_idx, name, *match_path, cached_path);
            let Some(haystack) = target else {
                return atom.negated;
            };
            regex.is_match(haystack)
        }
    };

    if atom.negated {
        !matched
    } else {
        matched
    }
}

fn resolve_target<'a>(
    vol: &VolumeIndex,
    entry_idx: u32,
    name: &'a str,
    match_path: bool,
    cached_path: &'a mut Option<String>,
) -> Option<&'a str> {
    if !match_path {
        return Some(name);
    }
    if cached_path.is_none() {
        *cached_path = vol.resolve_path(entry_idx);
    }
    cached_path.as_deref()
}

/// Strips Vietnamese and common Latin diacritics (plus combining diacritical marks U+0300..U+036F).
pub fn fold_diacritics(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        out.push(fold_char(ch));
    }
    out
}

#[inline]
fn normalize_needle_into(s: &str, match_case: bool, match_diacritics: bool, out: &mut String) {
    out.clear();
    if match_diacritics {
        if match_case {
            out.push_str(s);
        } else {
            for ch in s.chars() {
                if ch.is_ascii() {
                    out.push(ch.to_ascii_lowercase());
                } else {
                    for lc in ch.to_lowercase() {
                        out.push(lc);
                    }
                }
            }
        }
        return;
    }
    // Single-pass diacritic folding + optional lowercasing into reusable scratch buffer (0 allocs).
    for ch in s.chars() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let folded = fold_char(ch);
        if match_case {
            out.push(folded);
        } else if folded.is_ascii() {
            out.push(folded.to_ascii_lowercase());
        } else {
            for lc in folded.to_lowercase() {
                out.push(lc);
            }
        }
    }
}

#[inline]
fn normalize_needle(s: &str, match_case: bool, match_diacritics: bool) -> String {
    let mut out = String::with_capacity(s.len());
    normalize_needle_into(s, match_case, match_diacritics, &mut out);
    out
}

#[inline]
fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
        | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' => 'a',
        'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ'
        | 'Ẩ' | 'Ẫ' | 'Ậ' | 'Ä' | 'Å' => 'A',
        'đ' => 'd',
        'Đ' => 'D',
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' => 'e',
        'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' | 'Ë' => 'E',
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' => 'i',
        'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' | 'Î' | 'Ï' => 'I',
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
        | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ø' => 'o',
        'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ'
        | 'Ở' | 'Ỡ' | 'Ợ' | 'Ö' | 'Ø' => 'O',
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' => 'u',
        'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' | 'Û' | 'Ü' => 'U',
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' => 'y',
        'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' | 'Ÿ' => 'Y',
        'ç' => 'c',
        'Ç' => 'C',
        'ñ' => 'n',
        'Ñ' => 'N',
        other => other,
    }
}

#[inline]
fn cmp_ascii_ci(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

#[inline]
fn has_ext_in(entry: &FileEntry, name: &str, exts: &[String]) -> bool {
    if entry.is_dir() {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    // `exts` is kept sorted lowercase by `Default` / `set_category_extensions`; O(log K) zero-alloc lookup.
    exts.binary_search_by(|wanted| cmp_ascii_ci(wanted, ext))
        .is_ok()
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[inline]
fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_whole_word(haystack: &str, needle: &str, match_case: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    // Zero-allocation ASCII fast path using SIMD `memchr`/`memchr2`.
    if haystack.is_ascii() && needle.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle.as_bytes();
        let nlen = n.len();
        if nlen > h.len() {
            return false;
        }
        let first_lo = if match_case { n[0] } else { n[0].to_ascii_lowercase() };
        let first_hi = if match_case { n[0] } else { first_lo.to_ascii_uppercase() };
        let tail = &n[1..];
        let last_start = h.len() - nlen;
        let mut pos = 0usize;
        while pos <= last_start {
            let found = if first_lo == first_hi {
                memchr::memchr(first_lo, &h[pos..=last_start])
            } else {
                memchr::memchr2(first_lo, first_hi, &h[pos..=last_start])
            };
            let Some(rel) = found else {
                return false;
            };
            let start = pos + rel;
            let tail_ok = if match_case {
                &h[start + 1..start + nlen] == tail
            } else {
                h[start + 1..start + nlen]
                    .iter()
                    .zip(tail.iter())
                    .all(|(&hb, &nb)| hb.to_ascii_lowercase() == nb.to_ascii_lowercase())
            };
            if tail_ok {
                let end = start + nlen;
                let left_ok = start == 0 || !is_ascii_word_byte(h[start - 1]);
                let right_ok = end == h.len() || !is_ascii_word_byte(h[end]);
                if left_ok && right_ok {
                    return true;
                }
            }
            pos = start + 1;
        }
        return false;
    }

    let owned;
    let hay: &str = if match_case {
        haystack
    } else {
        owned = haystack.to_lowercase();
        &owned
    };

    let mut search_from = 0usize;
    while let Some(pos) = hay[search_from..].find(needle) {
        let start = search_from + pos;
        let end = start + needle.len();

        let left_ok = hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let right_ok = hay[end..].chars().next().is_none_or(|c| !is_word_char(c));

        if left_ok && right_ok {
            return true;
        }
        search_from = start + hay[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Zero-allocation ASCII `*` / `?` wildcard matcher (`pattern` must already be lowercase when `!match_case`).
fn wildcard_match_bytes(p: &[u8], t: &[u8], match_case: bool) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        let tb = if match_case { t[ti] } else { t[ti].to_ascii_lowercase() };
        if pi < p.len() && (p[pi] == b'?' || p[pi] == tb) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Standard `*` / `?` wildcard matcher (zero-alloc ASCII fast path; iterative two-pointer UTF-8 fallback).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        return wildcard_match_bytes(pattern.as_bytes(), text.as_bytes(), true);
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Zero-allocation case-insensitive ASCII prefix check (`lower_prefix` must already be lowercase).
#[inline]
fn starts_with_ascii_case_insensitive(haystack: &[u8], lower_prefix: &[u8]) -> bool {
    if lower_prefix.len() > haystack.len() {
        return false;
    }
    haystack[..lower_prefix.len()]
        .iter()
        .zip(lower_prefix.iter())
        .all(|(&h, &p)| h.to_ascii_lowercase() == p)
}

/// Zero-allocation case-insensitive ASCII suffix check (`lower_suffix` must already be lowercase).
#[inline]
fn ends_with_ascii_case_insensitive(haystack: &[u8], lower_suffix: &[u8]) -> bool {
    if lower_suffix.len() > haystack.len() {
        return false;
    }
    haystack[haystack.len() - lower_suffix.len()..]
        .iter()
        .zip(lower_suffix.iter())
        .all(|(&h, &p)| h.to_ascii_lowercase() == p)
}

/// SIMD-accelerated (`memchr2`), zero-allocation case-insensitive ASCII substring search returning
/// the first matching byte offset (`lower_needle` must already be lowercase).
#[inline]
fn find_ascii_case_insensitive_parts(
    haystack: &[u8],
    nlen: usize,
    first_lo: u8,
    first_hi: u8,
    tail: &[u8],
) -> Option<usize> {
    if nlen == 0 {
        return Some(0);
    }
    if nlen > haystack.len() {
        return None;
    }
    let last_start = haystack.len() - nlen;
    let mut pos = 0usize;
    while pos <= last_start {
        let found = if first_lo == first_hi {
            memchr::memchr(first_lo, &haystack[pos..=last_start])
        } else {
            memchr::memchr2(first_lo, first_hi, &haystack[pos..=last_start])
        };
        let rel = found?;
        let idx = pos + rel;
        if tail.is_empty()
            || haystack[idx + 1..idx + nlen]
                .iter()
                .zip(tail.iter())
                .all(|(&h, &n)| h.to_ascii_lowercase() == n)
        {
            return Some(idx);
        }
        pos = idx + 1;
    }
    None
}

/// SIMD-accelerated (`memchr2`), zero-allocation case-insensitive ASCII substring search
/// (`lower_needle` must already be lowercase).
#[inline]
fn contains_ascii_case_insensitive(haystack: &[u8], lower_needle: &[u8]) -> bool {
    if lower_needle.is_empty() {
        return true;
    }
    let first_lo = lower_needle[0];
    let first_hi = first_lo.to_ascii_uppercase();
    find_ascii_case_insensitive_parts(
        haystack,
        lower_needle.len(),
        first_lo,
        first_hi,
        &lower_needle[1..],
    )
    .is_some()
}

#[inline]
fn is_acronym_candidate(needle: &str) -> bool {
    let b = needle.as_bytes();
    b.len() >= 2 && b.len() <= 12 && b.iter().all(|c| c.is_ascii_alphanumeric())
}

/// Fast zero-allocation word-boundary / acronym fuzzy matcher (case-insensitive ASCII).
/// Matches queries like `vsc` -> `Visual Studio Code.lnk` or `bct12` -> `Bao cao thang 12.pdf`.
#[inline]
fn matches_word_boundary_acronym(hay: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen < 2 || hay.len() < nlen {
        return false;
    }
    let is_sep = |b: u8| matches!(b, b' ' | b'_' | b'-' | b'.' | b'(' | b'[' | b'/');
    let is_boundary = |i: usize| -> bool {
        if i == 0 {
            return true;
        }
        let prev = hay[i - 1];
        let cur = hay[i];
        is_sep(prev)
            || (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
            || (!prev.is_ascii_digit() && cur.is_ascii_digit())
            || (prev.is_ascii_digit() && cur.is_ascii_alphabetic())
    };

    let first = needle_lower[0];
    for start in 0..=hay.len() - nlen {
        if hay[start].to_ascii_lowercase() != first || !is_boundary(start) {
            continue;
        }
        let mut ni = 1usize;
        let mut prev_matched = start;
        let mut hi = start + 1;
        while hi < hay.len() && ni < nlen {
            let want = needle_lower[ni];
            if hay[hi].to_ascii_lowercase() == want && (hi == prev_matched + 1 || is_boundary(hi)) {
                prev_matched = hi;
                ni += 1;
            }
            hi += 1;
        }
        if ni == nlen {
            return true;
        }
    }
    false
}

/// Zero-allocation Damerau-Levenshtein distance <= 1 check between lowercase ASCII `needle`
/// and any word token (or stem) in `hay` (handles 1 transposition, insertion, deletion, or substitution).
#[inline]
fn is_edit_distance_at_most_one(a: &[u8], b: &[u8]) -> bool {
    let la = a.len();
    let lb = b.len();
    if la.abs_diff(lb) > 1 {
        return false;
    }
    if la == lb {
        let mut diffs = 0usize;
        let mut i = 0usize;
        while i < la {
            if a[i].to_ascii_lowercase() != b[i] {
                // Adjacent transposition check (`dosc` vs `docs`).
                if i + 1 < la
                    && a[i].to_ascii_lowercase() == b[i + 1]
                    && a[i + 1].to_ascii_lowercase() == b[i]
                {
                    diffs += 1;
                    i += 2;
                    if diffs > 1 {
                        return false;
                    }
                    continue;
                }
                diffs += 1;
                if diffs > 1 {
                    return false;
                }
            }
            i += 1;
        }
        return diffs <= 1;
    }
    // Insertion / deletion (lengths differ by 1): `shorter` vs `longer`.
    let (shorter, longer, shorter_is_hay) = if la < lb { (a, b, true) } else { (b, a, false) };
    let (mut si, mut li, mut skipped) = (0usize, 0usize, false);
    while si < shorter.len() && li < longer.len() {
        let sc = if shorter_is_hay {
            shorter[si].to_ascii_lowercase()
        } else {
            shorter[si]
        };
        let lc = if shorter_is_hay {
            longer[li]
        } else {
            longer[li].to_ascii_lowercase()
        };
        if sc == lc {
            si += 1;
            li += 1;
        } else if !skipped {
            skipped = true;
            li += 1;
        } else {
            return false;
        }
    }
    true
}

/// Checks if any word token or filename stem in `hay` is within edit distance 1 of lowercase `needle`.
#[inline]
fn matches_typo_fuzzy(hay: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if !(3..=24).contains(&nlen) || hay.len() < 2 {
        return false;
    }
    // Check stem (before last `.`) first.
    let stem = match memchr::memrchr(b'.', hay) {
        Some(dot) if dot > 0 => &hay[..dot],
        _ => hay,
    };
    if is_edit_distance_at_most_one(stem, needle_lower) {
        return true;
    }
    // Check individual word tokens split by non-alphanumeric separators.
    let mut start = 0usize;
    for (i, &b) in stem.iter().enumerate() {
        if !b.is_ascii_alphanumeric() {
            if i > start && is_edit_distance_at_most_one(&stem[start..i], needle_lower) {
                return true;
            }
            start = i + 1;
        }
    }
    if stem.len() > start && is_edit_distance_at_most_one(&stem[start..], needle_lower) {
        return true;
    }
    false
}

/// Computes `(0 = exact/stem, 1 = prefix, 2 = general)` from an ASCII match byte offset in O(1).
#[inline]
fn ascii_rank_from_pos(name_bytes: &[u8], needle_len: usize, pos: usize) -> u8 {
    if pos > 0 {
        return 2;
    }
    if name_bytes.len() == needle_len {
        return 0;
    }
    if name_bytes[needle_len] == b'.' && memchr::memchr(b'.', &name_bytes[needle_len + 1..]).is_none()
    {
        return 0;
    }
    1
}

/// Column sort modes matching Everything's `View -> Sort by` and clickable column headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortMode {
    #[default]
    Relevance,
    Name,
    Path,
    Extension,
}

/// Byte-size range filter parsed from Everything `size:` syntax (`size:>10mb`, `size:1mb..50mb`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeFilter {
    pub min_bytes: Option<u64>,
    pub max_bytes: Option<u64>,
    pub negated: bool,
}

impl SizeFilter {
    pub fn matches(&self, bytes: u64) -> bool {
        let in_range =
            self.min_bytes.is_none_or(|lo| bytes >= lo) && self.max_bytes.is_none_or(|hi| bytes <= hi);
        if self.negated { !in_range } else { in_range }
    }
}

/// Local calendar date `(year, month 1..=12, day 1..=31)` used for `dm:` comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SimpleDate {
    pub year: u16,
    pub month: u16,
    pub day: u16,
}

impl SimpleDate {
    pub fn to_days(self) -> i64 {
        // Howard Hinnant's civil-from-days inverse (exact Gregorian day count).
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = self.month as i64;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + self.day as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe
    }
}

/// Modified-date filter parsed from Everything `dm:` syntax (`dm:today`, `dm:thisweek`, `dm:2026-12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateFilter {
    pub min_day: Option<i64>,
    pub max_day: Option<i64>,
    pub negated: bool,
}

impl DateFilter {
    pub fn matches(&self, date: SimpleDate) -> bool {
        let d = date.to_days();
        let in_range =
            self.min_day.is_none_or(|lo| d >= lo) && self.max_day.is_none_or(|hi| d <= hi);
        if self.negated { !in_range } else { in_range }
    }
}

/// Extracts optional `size:` and `dm:` lazy metadata filters from a raw query string.
pub fn parse_metadata_filters(query: &str, today: SimpleDate) -> (Vec<SizeFilter>, Vec<DateFilter>) {
    let mut sizes = Vec::new();
    let mut dates = Vec::new();
    for tok in tokenize_query(query) {
        let (negated, body) = match tok.strip_prefix('!') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, tok.as_str()),
        };
        let lower = body.to_ascii_lowercase();
        if let Some(arg) = lower.strip_prefix("size:") {
            if let Some(mut sf) = parse_size_arg(arg) {
                sf.negated = negated;
                sizes.push(sf);
            }
        } else if let Some(arg) = lower
            .strip_prefix("dm:")
            .or_else(|| lower.strip_prefix("datemodified:"))
        {
            if let Some(mut df) = parse_date_arg(arg, today) {
                df.negated = negated;
                dates.push(df);
            }
        }
    }
    (sizes, dates)
}

/// Extracts optional `content:<term>` (or `!content:<term>`) filters from a raw query string.
/// Returns `(negated, lowercase_term)` pairs; empty terms are ignored.
pub fn parse_content_filters(query: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    for tok in tokenize_query(query) {
        let (negated, body) = match tok.strip_prefix('!') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, tok.as_str()),
        };
        let lower = body.to_lowercase();
        if let Some(rest) = strip_prefix_ci(body, &lower, "content:") {
            let term = rest.trim();
            if !term.is_empty() {
                out.push((negated, term.to_lowercase()));
            }
        }
    }
    out
}

/// Fast-path check whether a file on disk matches all `content:` filters.
/// Skips directories, known binary extensions, files > 5 MiB, and NUL-containing binaries.
pub fn file_matches_content(path: &str, filters: &[(bool, String)]) -> bool {
    const MAX_CONTENT_BYTES: u64 = 5 * 1024 * 1024;
    const BINARY_EXTS: &[&str] = &[
        "exe", "dll", "sys", "bin", "dat", "pdb", "obj", "o", "lib", "rlib", "so", "dylib",
        "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "heic", "avif", "psd", "tiff",
        "mp4", "mkv", "avi", "mov", "webm", "wmv", "flv", "m4v",
        "mp3", "wav", "flac", "ogg", "m4a", "aac", "wma",
        "zip", "rar", "7z", "tar", "gz", "xz", "bz2", "zst", "iso", "cab", "msi",
        "pdf", "docx", "xlsx", "pptx", "doc", "xls", "ppt",
        "ttf", "otf", "woff", "woff2", "eot", "sqlite", "db", "class", "pyc", "wasm",
    ];

    if filters.is_empty() {
        return true;
    }
    if let Some((_, ext)) = path.rsplit_once('.') {
        if BINARY_EXTS.iter().any(|&b| ext.eq_ignore_ascii_case(b)) {
            return false;
        }
    }
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let file_len = meta.len();
    if !meta.is_file() || file_len == 0 || file_len > MAX_CONTENT_BYTES {
        return false;
    }

    // Probe first 512 bytes on the stack to reject NUL-containing binaries before allocating RAM.
    let mut probe = [0u8; 512];
    let Ok(n0) = file.read(&mut probe) else {
        return false;
    };
    if n0 == 0 || memchr::memchr(0, &probe[..n0]).is_some() {
        return false;
    }

    let owned_bytes;
    let bytes: &[u8] = if (n0 as u64) >= file_len {
        &probe[..n0]
    } else {
        let mut buf = Vec::with_capacity(file_len as usize);
        buf.extend_from_slice(&probe[..n0]);
        if file.read_to_end(&mut buf).is_err() {
            return false;
        }
        owned_bytes = buf;
        &owned_bytes
    };

    let mut folded_cache: Option<String> = None;
    for (negated, needle_lower) in filters {
        let found = if needle_lower.is_ascii() {
            contains_ascii_case_insensitive(bytes, needle_lower.as_bytes())
        } else {
            let text = folded_cache.get_or_insert_with(|| {
                let s = String::from_utf8_lossy(bytes);
                normalize_needle(&s, false, false)
            });
            let folded_needle = normalize_needle(needle_lower, false, false);
            text.contains(&folded_needle)
        };
        if (*negated && found) || (!*negated && !found) {
            return false;
        }
    }
    true
}

fn parse_byte_unit(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    let mult: f64 = match s[split..].trim() {
        "" | "b" | "byte" | "bytes" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult).round().max(0.0) as u64)
}

fn parse_size_arg(arg: &str) -> Option<SizeFilter> {
    let a = arg.trim();
    match a {
        "empty" => return Some(SizeFilter { min_bytes: Some(0), max_bytes: Some(0), negated: false }),
        "tiny" => return Some(SizeFilter { min_bytes: Some(1), max_bytes: Some(10 * 1024), negated: false }),
        "small" => return Some(SizeFilter { min_bytes: Some(10 * 1024), max_bytes: Some(100 * 1024), negated: false }),
        "medium" => return Some(SizeFilter { min_bytes: Some(100 * 1024), max_bytes: Some(1024 * 1024), negated: false }),
        "large" => return Some(SizeFilter { min_bytes: Some(1024 * 1024), max_bytes: Some(16 * 1024 * 1024), negated: false }),
        "huge" => return Some(SizeFilter { min_bytes: Some(16 * 1024 * 1024), max_bytes: Some(128 * 1024 * 1024), negated: false }),
        "gigantic" => return Some(SizeFilter { min_bytes: Some(128 * 1024 * 1024 + 1), max_bytes: None, negated: false }),
        _ => {}
    }
    if let Some((lo, hi)) = a.split_once("..").or_else(|| a.split_once('-')) {
        let min_bytes = if lo.is_empty() { None } else { Some(parse_byte_unit(lo)?) };
        let max_bytes = if hi.is_empty() { None } else { Some(parse_byte_unit(hi)?) };
        if min_bytes.is_some() || max_bytes.is_some() {
            return Some(SizeFilter { min_bytes, max_bytes, negated: false });
        }
    }
    if let Some(rest) = a.strip_prefix(">=") {
        return Some(SizeFilter { min_bytes: Some(parse_byte_unit(rest)?), max_bytes: None, negated: false });
    }
    if let Some(rest) = a.strip_prefix("<=") {
        return Some(SizeFilter { min_bytes: None, max_bytes: Some(parse_byte_unit(rest)?), negated: false });
    }
    if let Some(rest) = a.strip_prefix('>') {
        return Some(SizeFilter { min_bytes: Some(parse_byte_unit(rest)?.saturating_add(1)), max_bytes: None, negated: false });
    }
    if let Some(rest) = a.strip_prefix('<') {
        return Some(SizeFilter { min_bytes: None, max_bytes: Some(parse_byte_unit(rest)?.saturating_sub(1)), negated: false });
    }
    let exact = parse_byte_unit(a)?;
    Some(SizeFilter { min_bytes: Some(exact), max_bytes: Some(exact), negated: false })
}

fn parse_ymd(s: &str) -> Option<(SimpleDate, SimpleDate)> {
    let parts: Vec<&str> = s.split(['-', '/']).collect();
    match parts.as_slice() {
        [y] if y.len() == 4 => {
            let yr: u16 = y.parse().ok()?;
            Some((
                SimpleDate { year: yr, month: 1, day: 1 },
                SimpleDate { year: yr, month: 12, day: 31 },
            ))
        }
        [y, m] => {
            let yr: u16 = y.parse().ok()?;
            let mo: u16 = m.parse().ok()?;
            if !(1..=12).contains(&mo) {
                return None;
            }
            Some((
                SimpleDate { year: yr, month: mo, day: 1 },
                SimpleDate { year: yr, month: mo, day: 31 },
            ))
        }
        [y, m, d] => {
            let yr: u16 = y.parse().ok()?;
            let mo: u16 = m.parse().ok()?;
            let dy: u16 = d.parse().ok()?;
            if !(1..=12).contains(&mo) || !(1..=31).contains(&dy) {
                return None;
            }
            let dt = SimpleDate { year: yr, month: mo, day: dy };
            Some((dt, dt))
        }
        _ => None,
    }
}

fn parse_date_arg(arg: &str, today: SimpleDate) -> Option<DateFilter> {
    let a = arg.trim();
    let td = today.to_days();
    match a {
        "today" => return Some(DateFilter { min_day: Some(td), max_day: Some(td), negated: false }),
        "yesterday" => return Some(DateFilter { min_day: Some(td - 1), max_day: Some(td - 1), negated: false }),
        "thisweek" => return Some(DateFilter { min_day: Some(td - 6), max_day: Some(td), negated: false }),
        "lastweek" => return Some(DateFilter { min_day: Some(td - 13), max_day: Some(td - 7), negated: false }),
        "thismonth" => {
            let lo = SimpleDate { year: today.year, month: today.month, day: 1 }.to_days();
            return Some(DateFilter { min_day: Some(lo), max_day: Some(td), negated: false });
        }
        "lastmonth" => {
            let (yr, mo) = if today.month == 1 { (today.year - 1, 12) } else { (today.year, today.month - 1) };
            let lo = SimpleDate { year: yr, month: mo, day: 1 }.to_days();
            let hi = SimpleDate { year: today.year, month: today.month, day: 1 }.to_days() - 1;
            return Some(DateFilter { min_day: Some(lo), max_day: Some(hi), negated: false });
        }
        "thisyear" => {
            let lo = SimpleDate { year: today.year, month: 1, day: 1 }.to_days();
            return Some(DateFilter { min_day: Some(lo), max_day: Some(td), negated: false });
        }
        "lastyear" => {
            let lo = SimpleDate { year: today.year - 1, month: 1, day: 1 }.to_days();
            let hi = SimpleDate { year: today.year - 1, month: 12, day: 31 }.to_days();
            return Some(DateFilter { min_day: Some(lo), max_day: Some(hi), negated: false });
        }
        _ => {}
    }
    if let Some(rest) = a.strip_prefix(">=") {
        let (lo, _) = parse_ymd(rest)?;
        return Some(DateFilter { min_day: Some(lo.to_days()), max_day: None, negated: false });
    }
    if let Some(rest) = a.strip_prefix("<=") {
        let (_, hi) = parse_ymd(rest)?;
        return Some(DateFilter { min_day: None, max_day: Some(hi.to_days()), negated: false });
    }
    if let Some(rest) = a.strip_prefix('>') {
        let (_, hi) = parse_ymd(rest)?;
        return Some(DateFilter { min_day: Some(hi.to_days() + 1), max_day: None, negated: false });
    }
    if let Some(rest) = a.strip_prefix('<') {
        let (lo, _) = parse_ymd(rest)?;
        return Some(DateFilter { min_day: None, max_day: Some(lo.to_days() - 1), negated: false });
    }
    let (lo, hi) = parse_ymd(a)?;
    Some(DateFilter {
        min_day: Some(lo.to_days()),
        max_day: Some(hi.to_days()),
        negated: false,
    })
}

/// Lightweight match handle (8 bytes) for virtual listviews (`LVS_OWNERDATA`).
/// Full paths are resolved lazily ONLY for the ~20-30 rows visible on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexMatch {
    pub drive: char,
    pub entry_idx: u32,
}

/// Virtual search response returning lightweight `(drive, entry_idx)` handles without resolving paths.
#[derive(Debug, Clone)]
pub struct RawSearchResponse {
    pub total_matches: usize,
    pub matches: Vec<IndexMatch>,
}

/// Single resolved search match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub drive: char,
    pub frn: u64,
    pub is_dir: bool,
    pub name: String,
    pub path: String,
}

/// Search output containing total match count and top-N lazily resolved hits.
#[derive(Debug, Clone)]
pub struct SearchResponse {
    pub total_matches: usize,
    pub results: Vec<SearchHit>,
}

/// Returns `true` when `new_q` is guaranteed to return a subset of `prev_q`'s results
/// (plain space-separated AND prefix extension with no OR/NOT/wildcard/modifier operators).
pub fn is_strict_refinement(prev_q: &str, new_q: &str) -> bool {
    let p = prev_q.trim();
    let n = new_q.trim();
    if p.is_empty() || n.len() <= p.len() || !n.starts_with(p) {
        return false;
    }
    let has_special = |s: &str| {
        s.bytes()
            .any(|b| matches!(b, b'|' | b'!' | b'*' | b'?' | b':' | b'"'))
    };
    !has_special(p) && !has_special(n)
}

impl SearchQuery {
    /// Extracts the lowercase ASCII needle when this query is the #1 common fast-path shape:
    /// `category == All`, single non-negated ASCII substring, case- & diacritic-insensitive, name-only.
    fn simple_ascii_folded_needle(&self) -> Option<&str> {
        if self.category != FilterCategory::All || self.branches.len() != 1 {
            return None;
        }
        let branch = &self.branches[0];
        if branch.len() != 1 {
            return None;
        }
        let atom = &branch[0];
        if atom.negated {
            return None;
        }
        match &atom.matcher {
            Matcher::Substring {
                folded,
                match_case: false,
                whole_word: false,
                match_path: false,
                match_diacritics: false,
                ..
            } if !folded.is_empty() && folded.is_ascii() => Some(folded.as_str()),
            _ => None,
        }
    }
}

impl IndexEngine {
    /// Searches all indexed volumes in parallel with default [`SearchOptions`].
    pub fn search(&self, query_str: &str, limit: usize) -> SearchResponse {
        self.search_with_options(query_str, limit, SearchOptions::default())
    }

    /// Searches all indexed volumes in parallel using `rayon` and [`SearchOptions`],
    /// lazily resolving full paths only for the top `limit` ranked matches.
    pub fn search_with_options(
        &self,
        query_str: &str,
        limit: usize,
        options: SearchOptions,
    ) -> SearchResponse {
        let query = SearchQuery::parse_with_options(query_str, options);
        let volumes_guard = self.read_volumes();
        let exts_guard = self.read_category_exts();
        let excludes_guard = self.read_exclude_patterns();
        let wanted_drive = options.drive_filter.map(|c| c.to_ascii_uppercase());

        let mut volumes: Vec<&VolumeIndex> = volumes_guard
            .values()
            .filter(|v| wanted_drive.is_none_or(|d| v.drive == d))
            .collect();
        volumes.sort_by_key(|v| v.drive);

        let mut total_matches = 0usize;
        let mut candidates: Vec<(u8, u16, usize, u32)> = Vec::new();

        for (vol_idx, vol) in volumes.iter().enumerate() {
            let excl_dirs = vol.build_excluded_dir_set(&excludes_guard);
            let has_excludes = !excludes_guard.is_empty();
            let mut matched: Vec<(u8, u16, usize, u32)> = vol
                .entries
                .par_iter()
                .enumerate()
                .filter_map(|(idx, entry)| {
                    if entry.is_deleted() {
                        return None;
                    }
                    if has_excludes {
                        if excl_dirs.contains(&entry.parent_frn)
                            || (entry.is_dir() && excl_dirs.contains(&entry.frn))
                        {
                            return None;
                        }
                    }
                    let name = vol.name_of(entry);
                    if has_excludes && name_matches_any_exclude(name, &excludes_guard) {
                        return None;
                    }
                    query
                        .match_rank(vol, idx as u32, entry, name, &exts_guard)
                        .map(|rank| (rank, entry.name_len, vol_idx, idx as u32))
                })
                .collect();

            total_matches += matched.len();
            candidates.append(&mut matched);
        }

        if candidates.len() > limit {
            candidates.select_nth_unstable_by_key(limit, |&(rank, len, _, _)| (rank, len));
            candidates.truncate(limit);
        }
        candidates.sort_unstable_by_key(|&(rank, len, vol_idx, idx)| (rank, len, vol_idx, idx));

        let mut results = Vec::with_capacity(candidates.len());
        for (_, _, vol_idx, idx) in candidates {
            let vol = volumes[vol_idx];
            if let Some(path) = vol.resolve_path(idx) {
                let entry = vol.entries[idx as usize];
                let name = vol.name_of(&entry).to_owned();
                results.push(SearchHit {
                    drive: vol.drive,
                    frn: entry.frn,
                    is_dir: entry.is_dir(),
                    name,
                    path,
                });
            }
        }

        SearchResponse {
            total_matches,
            results,
        }
    }

    /// Searches all indexed volumes in parallel and returns lightweight [`IndexMatch`] handles
    /// without resolving paths (ideal for Win32 `LVS_OWNERDATA` virtual listviews).
    ///
    /// Pass `max_ranked` (e.g. `2_500`) to cap sorting/storage while still returning exact `total_matches`.
    pub fn search_indices(
        &self,
        query_str: &str,
        options: SearchOptions,
        max_ranked: usize,
    ) -> RawSearchResponse {
        self.search_indices_cancellable(query_str, options, max_ranked, None)
            .unwrap_or(RawSearchResponse {
                total_matches: 0,
                matches: Vec::new(),
            })
    }

    /// Cancellable variant of [`Self::search_indices`] using per-thread top-K `fold`/`reduce`
    /// and 4,096-entry chunk cancellation checks so stale keystroke queries abort in `< 0.1 ms`.
    pub fn search_indices_cancellable(
        &self,
        query_str: &str,
        options: SearchOptions,
        max_ranked: usize,
        cancel_gen: Option<(&std::sync::atomic::AtomicU64, u64)>,
    ) -> Option<RawSearchResponse> {
        use std::sync::atomic::Ordering;

        let is_cancelled = || -> bool {
            cancel_gen.is_some_and(|(atom, expected)| atom.load(Ordering::Relaxed) != expected)
        };

        let query = SearchQuery::parse_with_options(query_str, options);
        let volumes_guard = self.read_volumes();
        let exts_guard = self.read_category_exts();
        let excludes_guard = self.read_exclude_patterns();
        let has_excludes = !excludes_guard.is_empty();
        let wanted_drive = options.drive_filter.map(|c| c.to_ascii_uppercase());

        let mut volumes: Vec<&VolumeIndex> = volumes_guard
            .values()
            .filter(|v| wanted_drive.is_none_or(|d| v.drive == d))
            .collect();
        volumes.sort_by_key(|v| v.drive);

        let prune_threshold = if max_ranked > 0 {
            max_ranked.saturating_mul(2).max(4096)
        } else {
            0
        };

        let simple_needle = query.simple_ascii_folded_needle();
        let mut total_matches = 0usize;
        let mut candidates: Vec<(u8, u16, char, u32)> = Vec::new();

        for vol in &volumes {
            if is_cancelled() {
                return None;
            }
            let drive = vol.drive;
            let excl_dirs = if has_excludes {
                vol.build_excluded_dir_set(&excludes_guard)
            } else {
                Default::default()
            };
            let is_excluded = |entry: &FileEntry, name: &str| -> bool {
                has_excludes
                    && (excl_dirs.contains(&entry.parent_frn)
                        || (entry.is_dir() && excl_dirs.contains(&entry.frn))
                        || name_matches_any_exclude(name, &excludes_guard))
            };
            let (vol_count, mut vol_top) = if let Some(needle) = simple_needle {
                // Dedicated hoisted SIMD fast-path for ~85% of interactive queries:
                // zero enum dispatch, zero `str::is_ascii()` scan (1-cycle flag bit),
                // zero heap allocs on Vietnamese filenames (per-thread scratch buffer),
                // and Top-K cutoff rejection to skip ~80% of pushes on broad 1-2 char queries.
                let nbytes = needle.as_bytes();
                let nlen = nbytes.len();
                let first_lo = nbytes[0];
                let first_hi = first_lo.to_ascii_uppercase();
                let tail = &nbytes[1..];
                let allow_acronym = is_acronym_candidate(needle);

                if vol.entries.len() < 16_384 {
                    let mut count = 0usize;
                    let mut local = Vec::<(u8, u16, char, u32)>::new();
                    let mut scratch = String::new();
                    for (idx, entry) in vol.entries.iter().enumerate() {
                        if entry.is_deleted() {
                            continue;
                        }
                        let name = vol.name_of(entry);
                        if is_excluded(entry, name) {
                            continue;
                        }
                        let rank = if entry.is_ascii() {
                            if let Some(pos) = find_ascii_case_insensitive_parts(
                                name.as_bytes(),
                                nlen,
                                first_lo,
                                first_hi,
                                tail,
                            ) {
                                ascii_rank_from_pos(name.as_bytes(), nlen, pos)
                            } else if allow_acronym
                                && matches_word_boundary_acronym(name.as_bytes(), nbytes)
                            {
                                3
                            } else {
                                continue;
                            }
                        } else {
                            normalize_needle_into(name, false, false, &mut scratch);
                            if let Some(pos) = scratch.find(needle) {
                                ascii_rank_from_pos(scratch.as_bytes(), nlen, pos)
                            } else if allow_acronym
                                && matches_word_boundary_acronym(scratch.as_bytes(), nbytes)
                            {
                                3
                            } else {
                                continue;
                            }
                        };
                        count += 1;
                        local.push((rank, entry.name_len, drive, idx as u32));
                    }
                    (count, local)
                } else {
                    vol.entries
                        .par_chunks(4096)
                        .enumerate()
                        .fold(
                            || {
                                (
                                    0usize,
                                    Vec::<(u8, u16, char, u32)>::new(),
                                    (u8::MAX, u16::MAX),
                                    String::with_capacity(256),
                                )
                            },
                            |(mut count, mut local, mut cutoff, mut scratch), (chunk_idx, chunk)| {
                                if is_cancelled() {
                                    return (count, local, cutoff, scratch);
                                }
                                let base_idx = chunk_idx * 4096;
                                for (offset, entry) in chunk.iter().enumerate() {
                                    if entry.is_deleted() {
                                        continue;
                                    }
                                    let name = vol.name_of(entry);
                                    if is_excluded(entry, name) {
                                        continue;
                                    }
                                    let rank = if entry.is_ascii() {
                                        if let Some(pos) = find_ascii_case_insensitive_parts(
                                            name.as_bytes(),
                                            nlen,
                                            first_lo,
                                            first_hi,
                                            tail,
                                        ) {
                                            ascii_rank_from_pos(name.as_bytes(), nlen, pos)
                                        } else if allow_acronym
                                            && (3, entry.name_len) <= cutoff
                                            && matches_word_boundary_acronym(name.as_bytes(), nbytes)
                                        {
                                            3
                                        } else {
                                            continue;
                                        }
                                    } else {
                                        normalize_needle_into(name, false, false, &mut scratch);
                                        if let Some(pos) = scratch.find(needle) {
                                            ascii_rank_from_pos(scratch.as_bytes(), nlen, pos)
                                        } else if allow_acronym
                                            && (3, entry.name_len) <= cutoff
                                            && matches_word_boundary_acronym(
                                                scratch.as_bytes(),
                                                nbytes,
                                            )
                                        {
                                            3
                                        } else {
                                            continue;
                                        }
                                    };
                                    count += 1;
                                    let key = (rank, entry.name_len);
                                    if key <= cutoff {
                                        local.push((rank, entry.name_len, drive, (base_idx + offset) as u32));
                                    }
                                }
                                if prune_threshold > 0 && local.len() >= prune_threshold {
                                    let (_, nth, _) = local.select_nth_unstable_by_key(
                                        max_ranked,
                                        |&(r, len, _, _)| (r, len),
                                    );
                                    cutoff = (nth.0, nth.1);
                                    local.truncate(max_ranked);
                                }
                                (count, local, cutoff, scratch)
                            },
                        )
                        .map(|(c, v, _, _)| (c, v))
                        .reduce(
                            || (0usize, Vec::new()),
                            |(ca, mut a), (cb, mut b)| {
                                let sum = ca + cb;
                                if a.len() < b.len() {
                                    std::mem::swap(&mut a, &mut b);
                                }
                                a.append(&mut b);
                                if prune_threshold > 0 && a.len() >= prune_threshold {
                                    a.select_nth_unstable_by_key(max_ranked, |&(r, len, _, _)| (r, len));
                                    a.truncate(max_ranked);
                                }
                                (sum, a)
                            },
                        )
                }
            } else if vol.entries.len() < 16_384 {
                let mut count = 0usize;
                let mut local = Vec::<(u8, u16, char, u32)>::new();
                for (idx, entry) in vol.entries.iter().enumerate() {
                    if entry.is_deleted() {
                        continue;
                    }
                    let name = vol.name_of(entry);
                    if is_excluded(entry, name) {
                        continue;
                    }
                    if let Some(rank) = query.match_rank(vol, idx as u32, entry, name, &exts_guard) {
                        count += 1;
                        local.push((rank, entry.name_len, drive, idx as u32));
                    }
                }
                (count, local)
            } else {
                vol.entries
                    .par_chunks(4096)
                    .enumerate()
                    .fold(
                        || (0usize, Vec::<(u8, u16, char, u32)>::new(), (u8::MAX, u16::MAX)),
                        |(mut count, mut local, mut cutoff), (chunk_idx, chunk)| {
                            if is_cancelled() {
                                return (count, local, cutoff);
                            }
                            let base_idx = chunk_idx * 4096;
                            for (offset, entry) in chunk.iter().enumerate() {
                                if entry.is_deleted() {
                                    continue;
                                }
                                let idx = (base_idx + offset) as u32;
                                let name = vol.name_of(entry);
                                if is_excluded(entry, name) {
                                    continue;
                                }
                                if let Some(rank) =
                                    query.match_rank(vol, idx, entry, name, &exts_guard)
                                {
                                    count += 1;
                                    let key = (rank, entry.name_len);
                                    if key <= cutoff {
                                        local.push((rank, entry.name_len, drive, idx));
                                    }
                                }
                            }
                            if prune_threshold > 0 && local.len() >= prune_threshold {
                                let (_, nth, _) = local.select_nth_unstable_by_key(
                                    max_ranked,
                                    |&(r, len, _, _)| (r, len),
                                );
                                cutoff = (nth.0, nth.1);
                                local.truncate(max_ranked);
                            }
                            (count, local, cutoff)
                        },
                    )
                    .map(|(c, v, _)| (c, v))
                    .reduce(
                        || (0usize, Vec::new()),
                        |(ca, mut a), (cb, mut b)| {
                            let sum = ca + cb;
                            if a.len() < b.len() {
                                std::mem::swap(&mut a, &mut b);
                            }
                            a.append(&mut b);
                            if prune_threshold > 0 && a.len() >= prune_threshold {
                                a.select_nth_unstable_by_key(max_ranked, |&(r, len, _, _)| (r, len));
                                a.truncate(max_ranked);
                            }
                            (sum, a)
                        },
                    )
            };

            if is_cancelled() {
                return None;
            }
            total_matches += vol_count;
            candidates.append(&mut vol_top);
            if prune_threshold > 0 && candidates.len() >= prune_threshold {
                candidates.select_nth_unstable_by_key(max_ranked, |&(r, len, _, _)| (r, len));
                candidates.truncate(max_ranked);
            }
        }

        // Zero-cost typo-tolerant fallback: runs ONLY when primary search yielded 0 matches.
        if total_matches == 0 && !is_cancelled() {
            if let Some(needle) = simple_needle.filter(|n| (3..=24).contains(&n.len())) {
                let nbytes = needle.as_bytes();
                let fuzzy_cap = max_ranked.clamp(1, 200);
                for vol in &volumes {
                    if is_cancelled() {
                        return None;
                    }
                    let drive = vol.drive;
                    let excl_dirs = if has_excludes {
                        vol.build_excluded_dir_set(&excludes_guard)
                    } else {
                        Default::default()
                    };
                    let mut matched: Vec<(u8, u16, char, u32)> = vol
                        .entries
                        .par_chunks(4096)
                        .enumerate()
                        .fold(
                            || (Vec::<(u8, u16, char, u32)>::new(), String::with_capacity(128)),
                            |(mut local, mut scratch), (chunk_idx, chunk)| {
                                if is_cancelled() {
                                    return (local, scratch);
                                }
                                let base_idx = chunk_idx * 4096;
                                for (offset, entry) in chunk.iter().enumerate() {
                                    if entry.is_deleted() {
                                        continue;
                                    }
                                    let name = vol.name_of(entry);
                                    if has_excludes
                                        && (excl_dirs.contains(&entry.parent_frn)
                                            || (entry.is_dir() && excl_dirs.contains(&entry.frn))
                                            || name_matches_any_exclude(name, &excludes_guard))
                                    {
                                        continue;
                                    }
                                    let hit = if entry.is_ascii() {
                                        matches_typo_fuzzy(name.as_bytes(), nbytes)
                                    } else {
                                        normalize_needle_into(name, false, false, &mut scratch);
                                        matches_typo_fuzzy(scratch.as_bytes(), nbytes)
                                    };
                                    if hit {
                                        local.push((4, entry.name_len, drive, (base_idx + offset) as u32));
                                    }
                                }
                                (local, scratch)
                            },
                        )
                        .map(|(v, _)| v)
                        .reduce(Vec::new, |mut a, mut b| {
                            a.append(&mut b);
                            a
                        });
                    total_matches += matched.len();
                    candidates.append(&mut matched);
                    if candidates.len() > fuzzy_cap * 2 {
                        candidates.select_nth_unstable_by_key(fuzzy_cap, |&(r, len, _, _)| (r, len));
                        candidates.truncate(fuzzy_cap);
                    }
                }
            }
        }

        if is_cancelled() {
            return None;
        }

        if max_ranked > 0 && candidates.len() > max_ranked {
            candidates.select_nth_unstable_by_key(max_ranked, |&(rank, len, _, _)| (rank, len));
            candidates.truncate(max_ranked);
        }
        // Sort top matches by relevance rank, then shorter filename first.
        // Skip Rayon thread wake-up overhead below 16,384 tiny tuples (single-threaded takes < 0.5 ms).
        if candidates.len() > 16_384 {
            candidates.par_sort_unstable_by_key(|&(rank, len, drive, idx)| (rank, len, drive, idx));
        } else {
            candidates.sort_unstable_by_key(|&(rank, len, drive, idx)| (rank, len, drive, idx));
        }

        let matches = candidates
            .into_iter()
            .map(|(_, _, drive, entry_idx)| IndexMatch { drive, entry_idx })
            .collect();

        Some(RawSearchResponse {
            total_matches,
            matches,
        })
    }

    /// Incrementally filters an exact previous match list (`prev.len() == prev_total`) against a
    /// stricter query in ~0.02–0.1 ms without re-scanning all volumes.
    pub fn narrow_indices(
        &self,
        prev: &[IndexMatch],
        query_str: &str,
        options: SearchOptions,
        max_ranked: usize,
    ) -> RawSearchResponse {
        let query = SearchQuery::parse_with_options(query_str, options);
        let volumes_guard = self.read_volumes();
        let exts_guard = self.read_category_exts();
        let wanted_drive = options.drive_filter.map(|c| c.to_ascii_uppercase());

        let mut candidates: Vec<(u8, u16, char, u32)> =
            Vec::with_capacity(prev.len().min(max_ranked.max(64)));
        let mut total_matches = 0usize;

        for &m in prev {
            if wanted_drive.is_some_and(|d| d != m.drive) {
                continue;
            }
            let Some(vol) = volumes_guard.get(&m.drive) else {
                continue;
            };
            let Some(entry) = vol.entries.get(m.entry_idx as usize) else {
                continue;
            };
            if entry.is_deleted() {
                continue;
            }
            let name = vol.name_of(entry);
            if let Some(rank) = query.match_rank(vol, m.entry_idx, entry, name, &exts_guard) {
                total_matches += 1;
                candidates.push((rank, entry.name_len, m.drive, m.entry_idx));
            }
        }

        if max_ranked > 0 && candidates.len() > max_ranked {
            candidates.select_nth_unstable_by_key(max_ranked, |&(rank, len, _, _)| (rank, len));
            candidates.truncate(max_ranked);
        }
        candidates.sort_unstable_by_key(|&(rank, len, drive, idx)| (rank, len, drive, idx));

        let matches = candidates
            .into_iter()
            .map(|(_, _, drive, entry_idx)| IndexMatch { drive, entry_idx })
            .collect();

        RawSearchResponse {
            total_matches,
            matches,
        }
    }

    /// Sorts virtual [`IndexMatch`] handles in-place by Name, Path, or Extension under a single read lock.
    /// Directories stay grouped before files on Name/Extension sorts (matching Windows Explorer & Everything).
    pub fn sort_matches(&self, matches: &mut [IndexMatch], mode: SortMode, ascending: bool) {
        if mode == SortMode::Relevance || matches.len() <= 1 {
            return;
        }
        let volumes = self.read_volumes();
        match mode {
            SortMode::Relevance => {}
            SortMode::Name => {
                // Zero-allocation parallel sort directly over arena `&str` slices.
                matches.par_sort_unstable_by(|a, b| {
                    let info = |m: &IndexMatch| -> (bool, &str) {
                        volumes
                            .get(&m.drive)
                            .and_then(|v| {
                                let e = v.entries.get(m.entry_idx as usize)?;
                                Some((!e.is_dir(), v.name_of(e)))
                            })
                            .unwrap_or((true, ""))
                    };
                    let (fa, na) = info(a);
                    let (fb, nb) = info(b);
                    let dir_cmp = fa.cmp(&fb);
                    if dir_cmp != std::cmp::Ordering::Equal {
                        return dir_cmp;
                    }
                    let ord = cmp_ascii_ci(na, nb);
                    if ascending { ord } else { ord.reverse() }
                });
            }
            SortMode::Extension => {
                // Zero-allocation parallel sort over `(ext, name)` slices.
                matches.par_sort_unstable_by(|a, b| {
                    let info = |m: &IndexMatch| -> (bool, &str, &str) {
                        volumes
                            .get(&m.drive)
                            .and_then(|v| {
                                let e = v.entries.get(m.entry_idx as usize)?;
                                let name = v.name_of(e);
                                let ext = if e.is_dir() {
                                    ""
                                } else {
                                    name.rsplit_once('.').map(|(_, x)| x).unwrap_or("")
                                };
                                Some((!e.is_dir(), ext, name))
                            })
                            .unwrap_or((true, "", ""))
                    };
                    let (fa, ea, na) = info(a);
                    let (fb, eb, nb) = info(b);
                    let dir_cmp = fa.cmp(&fb);
                    if dir_cmp != std::cmp::Ordering::Equal {
                        return dir_cmp;
                    }
                    let ord = cmp_ascii_ci(ea, eb).then_with(|| cmp_ascii_ci(na, nb));
                    if ascending { ord } else { ord.reverse() }
                });
            }
            SortMode::Path => {
                // Parallel O(N) path resolution + parallel sort.
                let mut keyed: Vec<(String, IndexMatch)> = matches
                    .par_iter()
                    .copied()
                    .map(|m| {
                        let p = volumes
                            .get(&m.drive)
                            .and_then(|v| v.resolve_path(m.entry_idx))
                            .unwrap_or_default();
                        (p, m)
                    })
                    .collect();
                keyed.par_sort_unstable_by(|a, b| {
                    let ord = cmp_ascii_ci(&a.0, &b.0);
                    if ascending { ord } else { ord.reverse() }
                });
                for (slot, (_, m)) in matches.iter_mut().zip(keyed) {
                    *slot = m;
                }
            }
        }
    }

    /// Searches all indexed volumes with [`DEFAULT_SEARCH_LIMIT`] (200).
    pub fn search_default(&self, query_str: &str) -> SearchResponse {
        self.search(query_str, DEFAULT_SEARCH_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntfs::mft::NTFS_ROOT_FRN;

    fn sample_engine() -> IndexEngine {
        let engine = IndexEngine::new();
        engine
            .add_or_update('C', 10, NTFS_ROOT_FRN, "Projects", true)
            .unwrap();
        engine
            .add_or_update('C', 11, 10, "Images", true)
            .unwrap();
        engine
            .add_or_update('C', 12, 10, "Báo cáo 2026.pdf", false)
            .unwrap();
        engine
            .add_or_update('C', 13, 11, "logo_dark.PNG", false)
            .unwrap();
        engine
            .add_or_update('C', 14, 11, "banner_home.jpg", false)
            .unwrap();
        engine
            .add_or_update('C', 15, 10, "notes.txt", false)
            .unwrap();
        engine
            .add_or_update('D', 16, NTFS_ROOT_FRN, "song.mp3", false)
            .unwrap();
        engine
    }

    #[test]
    fn test_search_multi_keyword_and_vietnamese() {
        let engine = sample_engine();
        let resp = engine.search("báo 2026", 200);
        assert_eq!(resp.total_matches, 1);
        assert_eq!(resp.results[0].path, "C:\\Projects\\Báo cáo 2026.pdf");
    }

    #[test]
    fn test_search_ext_filters() {
        let engine = sample_engine();

        let pdf = engine.search("ext:pdf", 200);
        assert_eq!(pdf.total_matches, 1);
        assert_eq!(pdf.results[0].name, "Báo cáo 2026.pdf");

        let imgs = engine.search("ext:png;jpg", 200);
        assert_eq!(imgs.total_matches, 2);
        let names: Vec<&str> = imgs.results.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"logo_dark.PNG"));
        assert!(names.contains(&"banner_home.jpg"));
    }

    #[test]
    fn test_search_folder_and_file_filters() {
        let engine = sample_engine();

        let folders = engine.search("folder:", 200);
        assert_eq!(folders.total_matches, 2);
        assert!(folders.results.iter().all(|r| r.is_dir));

        let files = engine.search("file: logo", 200);
        assert_eq!(files.total_matches, 1);
        assert!(!files.results[0].is_dir);
        assert_eq!(files.results[0].path, "C:\\Projects\\Images\\logo_dark.PNG");
    }

    #[test]
    fn test_search_respects_limit() {
        let engine = sample_engine();
        let resp = engine.search("file:", 2);
        assert_eq!(resp.total_matches, 5);
        assert_eq!(resp.results.len(), 2);
    }

    #[test]
    fn test_search_ranks_exact_and_prefix_first() {
        let engine = IndexEngine::new();
        engine
            .add_or_update('C', 20, NTFS_ROOT_FRN, "my_report_final.pdf", false)
            .unwrap();
        engine
            .add_or_update('C', 21, NTFS_ROOT_FRN, "report_2026.pdf", false)
            .unwrap();
        engine
            .add_or_update('C', 22, NTFS_ROOT_FRN, "report.pdf", false)
            .unwrap();

        let resp = engine.search("report", 10);
        assert_eq!(resp.results.len(), 3);
        assert_eq!(resp.results[0].name, "report.pdf");
        assert_eq!(resp.results[1].name, "report_2026.pdf");
        assert_eq!(resp.results[2].name, "my_report_final.pdf");
    }

    #[test]
    fn test_everything_boolean_wildcards_regex_macros_and_path() {
        let engine = sample_engine();

        // OR + NOT
        let or_not = engine.search("ext:pdf | ext:txt !notes", 200);
        assert_eq!(or_not.total_matches, 1);
        assert_eq!(or_not.results[0].name, "Báo cáo 2026.pdf");

        // Wildcard
        let glob = engine.search("logo_*.png", 200);
        assert_eq!(glob.total_matches, 1);
        assert_eq!(glob.results[0].name, "logo_dark.PNG");

        // Regex
        let re = engine.search(r"regex:^banner_.*\.jpg$", 200);
        assert_eq!(re.total_matches, 1);
        assert_eq!(re.results[0].name, "banner_home.jpg");

        // Built-in macro `audio:` and drive filter `d:`
        let audio = engine.search("audio: d:", 200);
        assert_eq!(audio.total_matches, 1);
        assert_eq!(audio.results[0].path, "D:\\song.mp3");

        // Path matching
        let by_path = engine.search("path:images\\logo", 200);
        assert_eq!(by_path.total_matches, 1);
        assert_eq!(by_path.results[0].name, "logo_dark.PNG");

        // Match case
        let cased = engine.search("case:PNG", 200);
        assert_eq!(cased.total_matches, 1);
        let cased_miss = engine.search("case:png", 200);
        assert_eq!(cased_miss.total_matches, 0);

        // Diacritics-insensitive by default (like Everything): "bao cao" matches "Báo cáo 2026.pdf"
        let folded = engine.search("bao cao", 200);
        assert_eq!(folded.total_matches, 1);
        assert_eq!(folded.results[0].name, "Báo cáo 2026.pdf");

        // Strict diacritics mode (`diacritics:` / Ctrl+M): "bao cao" does NOT match "Báo cáo 2026.pdf"
        let strict = engine.search("diacritics:bao", 200);
        assert_eq!(strict.total_matches, 0);

        // Drive scope option (`drive_filter`)
        let only_d = engine.search_indices(
            "",
            SearchOptions {
                drive_filter: Some('d'),
                ..SearchOptions::default()
            },
            200,
        );
        assert_eq!(only_d.total_matches, 1);
        assert_eq!(only_d.matches[0].drive, 'D');

        // Custom user-added extension via `set_category_extensions`
        engine
            .add_or_update('C', 99, 10, "future_photo.myfmt", false)
            .unwrap();
        assert_eq!(engine.search("pic: future_photo", 200).total_matches, 0);
        let mut exts = CategoryExtensions::default();
        exts.picture.push("myfmt".to_owned());
        engine.set_category_extensions(exts);
        assert_eq!(engine.search("pic: future_photo", 200).total_matches, 1);
    }

    #[test]
    fn test_parse_size_and_date_metadata_filters() {
        let today = SimpleDate {
            year: 2026,
            month: 12,
            day: 9,
        };
        let (sizes, dates) =
            parse_metadata_filters("video: size:>10mb size:<=100mb dm:thisweek", today);
        assert_eq!(sizes.len(), 2);
        assert!(!sizes[0].matches(10 * 1024 * 1024));
        assert!(sizes[0].matches(11 * 1024 * 1024));
        assert!(sizes[1].matches(100 * 1024 * 1024));
        assert!(!sizes[1].matches(101 * 1024 * 1024));

        assert_eq!(dates.len(), 1);
        assert!(dates[0].matches(SimpleDate { year: 2026, month: 12, day: 9 }));
        assert!(dates[0].matches(SimpleDate { year: 2026, month: 12, day: 3 }));
        assert!(!dates[0].matches(SimpleDate { year: 2026, month: 12, day: 1 }));
    }

    #[test]
    fn test_fast_path_and_incremental_narrow_indices() {
        let engine = sample_engine();
        let opts = SearchOptions::default();

        assert!(is_strict_refinement("ba", "bao"));
        assert!(is_strict_refinement("bao", "bao cao"));
        assert!(!is_strict_refinement("bao", "bao | pdf"));
        assert!(!is_strict_refinement("ext:p", "ext:pdf"));

        // Single ASCII needle exercises `simple_ascii_folded_needle` fast path on both ASCII & Vietnamese
        let broad = engine.search_indices("ba", opts, 200);
        let narrowed = engine.narrow_indices(&broad.matches, "bao cao", opts, 200);
        let full = engine.search_indices("bao cao", opts, 200);
        assert_eq!(narrowed.total_matches, full.total_matches);
        assert_eq!(narrowed.matches, full.matches);
        assert!(narrowed.total_matches >= 1);
    }

    #[test]
    fn test_search_acronym_and_fuzzy_word_boundary() {
        let engine = IndexEngine::new();
        engine.add_or_update('C', 10, NTFS_ROOT_FRN, "Visual Studio Code.lnk", false).unwrap();
        engine.add_or_update('C', 11, NTFS_ROOT_FRN, "vsc_settings.json", false).unwrap();
        engine.add_or_update('C', 12, NTFS_ROOT_FRN, "Báo cáo tháng 12.pdf", false).unwrap();
        engine.add_or_update('C', 13, NTFS_ROOT_FRN, "av_super_car.txt", false).unwrap();

        // Exact/prefix substring (`vsc_settings.json`) MUST rank before acronym (`Visual Studio Code.lnk`)
        let vsc = engine.search("vsc", 20);
        let names: Vec<&str> = vsc.results.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["vsc_settings.json", "Visual Studio Code.lnk"]);

        // Vietnamese folded acronym + trailing digits (`bct12` -> `Báo cáo tháng 12.pdf`)
        let bct = engine.search("bct12", 20);
        assert_eq!(bct.results.len(), 1);
        assert_eq!(bct.results[0].name, "Báo cáo tháng 12.pdf");
    }

    #[test]
    fn test_core_exclude_patterns_and_typo_fuzzy_fallback() {
        let engine = IndexEngine::new();
        engine.add_or_update('C', 10, NTFS_ROOT_FRN, "project", true).unwrap();
        engine.add_or_update('C', 11, 10, "node_modules", true).unwrap();
        engine.add_or_update('C', 12, 11, "pkg", true).unwrap();
        engine.add_or_update('C', 13, 12, "report.js", false).unwrap();
        engine.add_or_update('C', 14, 10, "report.pdf", false).unwrap();
        engine.add_or_update('C', 15, 10, "docs_guide.md", false).unwrap();

        engine.set_exclude_patterns(vec!["node_modules".to_owned()]);
        let r = engine.search("report", 20);
        assert_eq!(r.total_matches, 1);
        assert_eq!(r.results[0].name, "report.pdf");

        // Typo fallback activates when primary search returns 0 matches (`reprot` -> `report.pdf`, `dosc` -> `docs_guide.md`)
        let typo1 = engine.search_indices("reprot", SearchOptions::default(), 20);
        assert_eq!(typo1.total_matches, 1);
        let typo2 = engine.search_indices("dosc", SearchOptions::default(), 20);
        assert_eq!(typo2.total_matches, 1);
    }
}
