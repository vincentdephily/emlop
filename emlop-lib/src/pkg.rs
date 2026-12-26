//! Provides basic package-handling types

use crate::{ArgError, ArgParse, PkgMoves};

/// Parts of a ebuild name-version
///
/// Eg `app-portage/emlop-1.2.3-r4` splits into `categ/name-major.minor.patch-revision`
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug))]
pub enum NameVersionPart {
    Categ,
    Name,
    Major,
    Minor,
    Patch,
    Revision,
}
impl ArgParse<String, ()> for NameVersionPart {
    fn parse(v: &String, _: (), s: &'static str) -> Result<Self, ArgError> {
        match v.as_str() {
            "c" | "category" => Ok(Self::Categ),
            "n" | "name" => Ok(Self::Name),
            "m" | "major" => Ok(Self::Major),
            "i" | "minor" => Ok(Self::Minor),
            "p" | "patch" => Ok(Self::Patch),
            "r" | "revision" => Ok(Self::Revision),
            _ => {
                Err(ArgError::new(v, s).pos("(c)ategory (n)ame (m)ajor m(i)nor (p)atch (r)evision"))
            },
        }
    }
}

/// Package (aka ebuild) name and version
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameVersion {
    key: String,
    pos: usize,
}
impl NameVersion {
    /// Parse a string like "app-portage/emlop-0.9.0" into `Self`
    // Algorithm is taken from history.rs and more thoroughly tested there
    pub fn try_new(key: &str) -> Option<Self> {
        let mut pos = 0;
        loop {
            pos += key[pos..].find('-')?;
            if pos > 0 && key.as_bytes().get(pos + 1)?.is_ascii_digit() {
                return Some(Self { key: key.to_string(), pos: pos + 1 });
            }
            pos += 1;
        }
    }
    /// Create new [Self] using precomputed `pos` (not public, because unchecked)
    pub(crate) fn new(key: String, pos: usize) -> Self {
        Self { key, pos }
    }
    /// Return the full `"app-portage/emlop-0.9.0"` (ref)
    pub fn name_ver(&self) -> &str {
        &self.key
    }
    /// Return the full `"app-portage/emlop-0.9.0"` (owned)
    pub fn into_name_ver(self) -> String {
        self.key
    }
    /// Return the `"app-portage/emlop"` part (ref)
    pub fn name(&self) -> &str {
        &self.key[..(self.pos - 1)]
    }
    /// Return the `"app-portage/emlop"` part (owned)
    pub fn into_name(mut self) -> String {
        self.key.truncate(self.pos - 1);
        self.key
    }
    /// Return the `"app-portage/emlop"` part, using the updated name (ref)
    ///
    /// This is equivalent to `nv.moved(&moves).name()` but more efficient,
    pub fn moved_name<'a>(&'a self, moves: &'a PkgMoves) -> &'a str {
        match moves.0.get(&self.key[..self.pos - 1]) {
            Some(new) => new,
            None => &self.key[..self.pos - 1],
        }
    }
    /// Return the `"app-portage/emlop"` part, using the updated name (owned)
    ///
    /// This is equivalent to `nv.moved(&moves).into_name()` but more efficient,
    pub fn into_moved_name(mut self, moves: &PkgMoves) -> String {
        match moves.0.get(&self.key[..self.pos - 1]) {
            Some(new) => new.clone(),
            None => {
                self.key.truncate(self.pos - 1);
                self.key
            },
        }
    }
    /// Return the `"0.9.0"` part (ref)
    pub fn ver(&self) -> &str {
        &self.key[self.pos..]
    }
    /// Replace name with the latest one according to [PkgMoves]
    pub fn moved(mut self, moves: &PkgMoves) -> Self {
        if let Some(new) = moves.0.get(&self.key[..self.pos - 1]) {
            self.key.replace_range(..self.pos - 1, new);
            self.pos = new.len() + 1;
        }
        self
    }
    /// Return from the start up to the specified [NameVersionPart] (owned)
    pub fn into_part(mut self, part: NameVersionPart) -> String {
        use NameVersionPart as P;
        let cut = match part {
            P::Categ => self.key.find('/').unwrap_or(self.pos - 1),
            P::Name => self.pos - 1,
            P::Major => self.version_part(1),
            P::Minor => self.version_part(2),
            P::Patch => self.version_part(3),
            P::Revision => return self.key,
        };
        self.key.truncate(cut);
        self.key
    }
    fn version_part(&self, mut count: usize) -> usize {
        let mut cut = self.pos - 1;
        for (n, c) in self.key[self.pos..].char_indices() {
            match c {
                '0'..='9' => cut = self.pos + n + 1,
                '.' if count != 1 => count -= 1,
                _ => break,
            }
        }
        cut
    }
}

/// Package name/version plus binary flag
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pkg {
    /// Name and version
    pub nv: NameVersion,
    /// Whether package is (getting) installed from binary or compiled
    pub bin: bool,
}
impl Pkg {
    pub fn try_new(key: &str, bin: bool) -> Option<Self> {
        Some(Self { nv: NameVersion::try_new(key)?, bin })
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    impl PartialEq<(&str, &str)> for Pkg {
        fn eq(&self, p: &(&str, &str)) -> bool {
            self.nv.name() == p.0 && self.nv.ver() == p.1
        }
    }

    #[test]
    fn pkg_new() {
        assert_eq!(Some(Pkg { nv: NameVersion { key: String::from("foo-1.2"), pos: 4 },
                              bin: true }),
                   Pkg::try_new("foo-1.2", true));
        assert_eq!(None, Pkg::try_new("foo1.2", true));
    }

    #[test]
    fn nameversion_partial() {
        use NameVersionPart as P;
        let f = |s: &str, n| NameVersion::try_new(s).unwrap().into_part(n);
        for (out, in_s, in_n) in [// Base cases
                                  ("foo", "foo/bar-1.2.3-rc1", P::Categ),
                                  ("foo/bar", "foo/bar-1.2.3.4-rc5", P::Name),
                                  ("foo/bar-1", "foo/bar-1.2.3.4-rc5", P::Major),
                                  ("foo/bar-1.2", "foo/bar-1.2.3.4-rc5", P::Minor),
                                  ("foo/bar-1.2.3", "foo/bar-1.2.3.4-rc5", P::Patch),
                                  ("foo/bar-1.2.3.4-rc5", "foo/bar-1.2.3.4-rc5", P::Revision),
                                  // Short version
                                  ("foo/bar-1", "foo/bar-1", P::Patch),
                                  // Weird formats
                                  ("foo/bar-1", "foo/bar-1foo", P::Patch),
                                  ("foobar", "foobar-1.2", P::Categ),
                                  ("foobar", "foobar-1.2", P::Name),
                                  ("foo/bar-1foo", "foo/bar-1foo", P::Revision)]
        {
            assert_eq!(out, &f(in_s, in_n), "{in_s:?}.into_partial({in_n:?}) should be {out:?}");
        }
    }
}
