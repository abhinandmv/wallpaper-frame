//! Semantic versions: `v1.2.3`, `1.2.3-beta.2`, `1.2.3+build.5`. Pure.

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Dot-separated pre-release identifiers; empty for a release.
    pub pre: Vec<String>,
    /// Build metadata; ignored for ordering and equality.
    pub build: String,
}

impl Version {
    /// Parses an optional leading `v`, `MAJOR.MINOR.PATCH`, optional `-pre`, optional `+build`.
    pub fn parse(s: &str) -> Result<Version, String> {
        let bad = || format!("not a version: {s:?}");
        let t = s.trim();
        let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
        let idents = |p: &str| -> Result<Vec<String>, String> {
            p.split('.')
                .map(|i| {
                    let ok =
                        !i.is_empty() && i.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
                    ok.then(|| i.to_owned()).ok_or_else(bad)
                })
                .collect()
        };
        let (t, build) = match t.split_once('+') {
            Some((a, b)) => (a, idents(b)?.join(".")),
            None => (t, String::new()),
        };
        let (core, pre) = match t.split_once('-') {
            Some((a, b)) => (a, idents(b)?),
            None => (t, Vec::new()),
        };
        let num = |p: &str| {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if !digits || (p.len() > 1 && p.starts_with('0')) {
                return Err(bad());
            }
            p.parse::<u64>().map_err(|_| bad())
        };
        let parts: Vec<&str> = core.split('.').collect();
        let [ma, mi, pa] = parts[..] else {
            return Err(bad());
        };
        Ok(Version {
            major: num(ma)?,
            minor: num(mi)?,
            patch: num(pa)?,
            pre,
            build,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

/// `1.2.3` or `1.2.3-beta.2` (no `v`, no build metadata), as used in asset names.
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre.join("."))?;
        }
        Ok(())
    }
}
