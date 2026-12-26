//! Handles parsing of current emerge state.

use crate::{Ansi, ArgError, ArgParse};
use log::*;
use regex::Regex;
use serde::Deserialize;
use serde_json::from_reader;
use std::{collections::HashMap,
          fs::File,
          io::{BufRead, BufReader, Read},
          path::PathBuf,
          time::Instant};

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

/// Parse portage pretend (`emerge foo -pv`) output
///
/// Extracts which packages would get compiled.
pub fn get_pretend<R: Read>(reader: R, filename: &str) -> Vec<Pkg> {
    debug!("get_pretend input={filename}");
    let mut out = vec![];
    let re = Regex::new("^\\[([a-z]+)[^]]*\\] +([^ :\\n]+)").unwrap();
    let mut buf = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match buf.read_line(&mut line) {
            // End of file or some other error
            Ok(0) | Err(_) => break,
            // Got a line, see if it's a pkg merge
            Ok(_) => {
                if let Some(c) = re.captures(&line) {
                    let bin = match &c[1] {
                        "ebuild" => false,
                        "binary" => true,
                        _ => continue,
                    };
                    match Pkg::try_new(&c[2], bin) {
                        Some(p) => out.push(p),
                        None => warn!("Cannot parse {line}"),
                    }
                }
            },
        }
    }
    out
}


/// Default location of portage `mtimedb` file
pub const DEFAULT_MTIMEDB: &str = "/var/cache/edb/mtimedb";

#[derive(Deserialize)]
struct Resume {
    mergelist: Vec<Vec<String>>,
}
#[derive(Deserialize, Default)]
/// Portage mtime database
///
/// We only extract update files and resume lists.
pub struct Mtimedb {
    resume: Option<Resume>,
    resume_backup: Option<Resume>,
    updates: Option<HashMap<String, i64>>,
}
impl Mtimedb {
    /// Load db file
    ///
    /// Pass [DEFAULT_MTIMEDB] if unsure.
    pub fn new(file: &str) -> Self {
        Self::try_new(file).unwrap_or_default()
    }
    fn try_new(file: &str) -> Option<Self> {
        let now = Instant::now();
        let reader = File::open(file).map_err(|e| warn!("Cannot open {file:?}: {e}")).ok()?;
        let r = from_reader(reader).map_err(|e| warn!("Cannot parse {file:?}: {e}")).ok();
        debug!("Loaded {file} in {:?}", now.elapsed());
        r
    }

    /// Return the list of packages that portage has saved for resuming
    ///
    /// Portage maintains a "main" and a "backup" list, but the state can get messy especially when
    /// more than two emerge commands are running concurently.
    pub fn resume_list(&self, kind: ResumeKind) -> Vec<Pkg> {
        let r = self.try_resume_list(kind).unwrap_or_default();
        debug!("Loaded {kind:?} resume list: {r:?}");
        r
    }
    fn try_resume_list(&self, kind: ResumeKind) -> Option<Vec<Pkg>> {
        let r = match kind {
            ResumeKind::Either | ResumeKind::Auto => self.resume
                                                         .as_ref()
                                                         .filter(|o| !o.mergelist.is_empty())
                                                         .or(self.resume_backup.as_ref())?,
            ResumeKind::Main => self.resume.as_ref()?,
            ResumeKind::Backup => self.resume_backup.as_ref()?,
            ResumeKind::No => return Some(vec![]),
        };
        Some(r.mergelist
              .iter()
              .filter_map(|v| {
                  v.get(2).and_then(|s| Pkg::try_new(s, v.first().is_some_and(|b| b == "binary")))
              })
              .collect())
    }
}

#[derive(Clone, Copy, Debug)]
/// Selector for emerge resume list
pub enum ResumeKind {
    /// Main or backup or (to be implemented by the caller) no list
    Auto,
    /// Main or backup list
    Either,
    /// Main list
    Main,
    /// Backup list
    Backup,
    /// No list
    No,
}
impl ArgParse<String, ()> for ResumeKind {
    fn parse(v: &String, _: (), s: &'static str) -> Result<Self, ArgError> {
        match v.as_str() {
            "a" | "auto" => Ok(Self::Auto),
            "e" | "either" => Ok(Self::Either),
            "m" | "main" => Ok(Self::Main),
            "b" | "backup" => Ok(Self::Backup),
            "n" | "no" => Ok(Self::No),
            _ => Err(ArgError::new(v, s).pos("(a)uto (e)ither (m)ain (b)ackup (n)o")),
        }
    }
}

/// Map old ebuild names to new ones
///
/// Portage keeps track of ebuild renames (for example `dev-util/lldb -> llvm-core/lldb`), in
/// quarterly updates files. Emlop can use that info to retain merge statistics across renames.
///
/// [PkgMoves] holds the mapping, and [NameVersion] does the lookups.
///
/// ```
/// # use emlop_lib::*;
/// // Load the package move definitions referenced by the mtime db
/// let db = Mtimedb::new("tests/mtimedb.updates");
/// let moves = PkgMoves::new(&db);
/// // Lookup the new name of `doxygen`
/// let nv = NameVersion::try_new("app-doc/doxygen-1.2").expect("Invalid NameVersion atom");
/// assert_eq!(nv.moved(&moves).name_ver(), "app-text/doxygen-1.2");
/// ```
pub struct PkgMoves(HashMap<String, String>);
impl PkgMoves {
    /// Parse package moves using file list from portagedb
    pub fn new(db: &Mtimedb) -> Self {
        let r = Self::try_new(db).unwrap_or_default();
        trace!("Package moves: {r:?}");
        Self(r)
    }

    /// Compare update file names in reverse chronological order
    fn cmp_update_files(a: &&String, b: &&String) -> std::cmp::Ordering {
        // Find the file part
        let a = &a.as_bytes()[a.rfind('/').map_or(0, |n| n + 1)..];
        let b = &b.as_bytes()[b.rfind('/').map_or(0, |n| n + 1)..];
        // If it looks like "Quarter-Year", rewrite it as "YearQuarter"
        let a = if let &[q, b'Q', b'-', y1, y2, y3, y4] = a { &[y1, y2, y3, y4, q] } else { a };
        let b = if let &[q, b'Q', b'-', y1, y2, y3, y4] = b { &[y1, y2, y3, y4, q] } else { b };
        b.cmp(a)
    }

    /// Load, sort and parse update files
    fn try_new(db: &Mtimedb) -> Option<HashMap<String, String>> {
        let now = Instant::now();
        let mut files: Vec<_> = db.updates.as_ref()?.keys().collect();
        files.sort_unstable_by(Self::cmp_update_files);
        let mut moves = HashMap::new();
        for f in &files {
            Self::parse(&mut moves, f);
        }
        debug!("Loaded {} package moves from {} files in {:?}",
               moves.len(),
               files.len(),
               now.elapsed());
        Some(moves)
    }

    fn parse(moves: &mut HashMap<String, String>, file: &str) -> Option<()> {
        trace!("Parsing {file}");
        let f = File::open(file).map_err(|e| warn!("Cannot open {file:?}: {e}")).ok()?;
        for line in
            BufReader::new(f).lines().map_while(Result::ok).filter(|l| l.starts_with("move "))
        {
            if let Some((from, to)) = line[5..].split_once(' ') {
                // Portage rewrites each repo's update files so that entries point directly to the
                // final name, but there can still be cross-repo chains, which we untangle
                // here. Assumes we're parsing files newest-first.
                if let Some(to_final) = moves.get(to) {
                    if from != to_final {
                        trace!("Using move {from} -> {to_final} instead -> {to} in {file}");
                        moves.insert(from.to_owned(), to_final.clone());
                    } else {
                        trace!("Ignoring move {from} -> {to} in {file}");
                    }
                } else {
                    // TODO: MSRV 1.?? try_insert https://github.com/rust-lang/rust/issues/82766
                    moves.entry(from.to_owned()).or_insert_with(|| to.to_owned());
                }
            }
        }
        Some(())
    }
}

/// Default location of portage `$PORTAGE_TMPDIR` folder
pub const DEFAULT_TMPDIR: &str = "/var/tmp";

/// Retrieve summary info from the build log
///
/// * `tmpdirs` are possible `$PORTAGE_TMPDIR` paths. If unsure, start with `vec![`[DEFAULT_TMPDIR]`]` and use
///   [EmergeInfo::new()](crate::EmergeInfo::new()) to detect live values.
/// * `max` is the line length extracted from the log
pub fn get_buildlog(pkg: &Pkg, tmpdirs: &Vec<PathBuf>, max: usize) -> Option<String> {
    for dir in tmpdirs {
        let name = dir.join("portage").join(pkg.nv.name_ver()).join("temp/build.log");
        if let Ok(file) = File::open(&name).map_err(|e| warn!("Cannot open {name:?}: {e}")) {
            info!("Build log: {}", name.display());
            return Some(read_buildlog(file, max));
        }
    }
    None
}
fn read_buildlog(file: File, max: usize) -> String {
    let mut last = String::new();
    for line in rev_lines::RevLines::new(BufReader::new(file)).map_while(Result::ok) {
        if line.starts_with(">>>") {
            let tag = line.split_ascii_whitespace().skip(1).take(2).collect::<Vec<_>>().join(" ");
            return if last.is_empty() {
                format!(" ({})", tag.trim_matches('.'))
            } else {
                format!(" ({}: {})", tag.trim_matches('.'), last)
            };
        }
        if last.is_empty() {
            let stripped = Ansi::strip(&line, max);
            if stripped.chars().any(char::is_alphanumeric) {
                last = stripped;
            }
        }
    }
    format!(" ({last})")
}


#[cfg(test)]
mod tests {
    use super::*;

    impl PartialEq<(&str, &str)> for Pkg {
        fn eq(&self, p: &(&str, &str)) -> bool {
            self.nv.name() == p.0 && self.nv.ver() == p.1
        }
    }

    fn open_testfixture(file: &str) -> File {
        File::open(&format!("tests/{file}")).expect(&format!("can't open {file:?}"))
    }

    /// Check that `get_pretend()` has the expected output
    fn check_pretend(file: &str, expect: &[(&str, &str)]) {
        let parsed: Vec<_> = get_pretend(open_testfixture(file), file);
        assert_eq!(&parsed, expect, "failed expect for {file}");
    }

    #[test]
    fn pretend_basic() {
        let out = [("sys-devel/gcc", "6.4.0-r1"),
                   ("sys-libs/readline", "7.0_p3"),
                   ("app-portage/emlop", "0.1.0_p20180221"),
                   ("app-shells/bash", "4.4_p12"),
                   ("dev-db/postgresql", "10.3")];
        check_pretend("emerge-p.basic.out", &out);
        check_pretend("emerge-pv.basic.out", &out);
    }

    #[test]
    fn pretend_blocker() {
        let out = [("app-admin/syslog-ng", "3.13.2"), ("dev-lang/php", "7.1.13")];
        check_pretend("emerge-p.blocker.out", &out);
    }

    /// Check that `get_resume()` has the expected output
    fn check_resume(kind: ResumeKind, file: &str, expect: Option<&[(&str, bool)]>) {
        let expect_pkg: Option<Vec<Pkg>> =
            expect.map(|o| o.into_iter().map(|(s, b)| Pkg::try_new(s, *b).unwrap()).collect());
        let res = Mtimedb::try_new(&format!("tests/{file}")).and_then(|m| m.try_resume_list(kind));
        assert_eq!(expect_pkg, res, "Mismatch for {file}");
    }

    #[test]
    fn resume() {
        let _ = env_logger::try_init();
        let main = &[("dev-lang/rust-1.65.0", false), ("app-portage/emlop-0.5.0", false)];
        let bkp =
            &[("app-portage/dummybuild-0.1.600", false), ("app-portage/dummybuild-0.1.60", false)];
        let bin = &[("sys-devel/clang-19", false), ("www-client/falkon-24.08.3", true)];
        check_resume(ResumeKind::Main, "mtimedb.ok", Some(main));
        check_resume(ResumeKind::Backup, "mtimedb.ok", Some(bkp));
        check_resume(ResumeKind::No, "mtimedb.ok", Some(&[]));
        check_resume(ResumeKind::Either, "mtimedb.ok", Some(main));
        check_resume(ResumeKind::Either, "mtimedb.backuponly", Some(bkp));
        check_resume(ResumeKind::Either, "mtimedb.empty", None);
        check_resume(ResumeKind::Either, "mtimedb.mainempty", Some(bkp));
        check_resume(ResumeKind::Either, "mtimedb.noresume", None);
        check_resume(ResumeKind::Either, "mtimedb.badjson", None);
        check_resume(ResumeKind::Either, "mtimedb.binaries", Some(bin));
    }

    #[test]
    fn pkg_new() {
        assert_eq!(Some(Pkg { nv: NameVersion { key: String::from("foo-1.2"), pos: 4 },
                              bin: true }),
                   Pkg::try_new("foo-1.2", true));
        assert_eq!(None, Pkg::try_new("foo1.2", true));
    }

    #[test]
    fn buildlog() {
        for (file, lim, res) in
            [("build.log.empty", 20, ""),
             ("build.log.notag", 50, "* Upstream:   phil@riverbankcomputing.com pyqt@riv..."),
             ("build.log.onlytag", 30, "Unpacking source"),
             ("build.log.trim", 20, "Unpacking source: 102 |         HTTP2W..."),
             ("build.log.short", 20, "Configuring source: done"),
             ("build.log.color", 100, "Unpacking source: 0:57.55    Compiling syn v1.0.99"),
             ("build.log.color", 15, "Unpacking source: 0:57.55    Comp...")]
        {
            assert_eq!(format!(" ({res})"), read_buildlog(open_testfixture(file), lim));
        }
    }

    #[test]
    fn pkgmoves() {
        // It's interesting to run this test with RUST_LOG=trace. Expect:
        // * "Cannot open test/notfound: No such file or directory"
        // * "Using default sort ..." (depending on random hashmap seed)
        // * "Using move chain/v1 -> chain/v3 instead -> chain/v2 in tests/4Q-2022"
        // * "Ignoring move loop/final -> loop/from in test/4Q-2022"
        let _ = env_logger::try_init();
        let moves = PkgMoves::new(&Mtimedb::try_new("tests/mtimedb.updates").unwrap());
        for (have, want, why) in
            [// Basic cases
             ("app-doc/doxygen", "app-text/doxygen", "simple move in 2024"),
             ("x11-libs/libva", "media-libs/libva", "simple move in 2022"),
             ("notmoved", "notmoved", "unknown string should return original string"),
             ("dev-haskell/extra", "dev-haskell/extra", "slotmoves should be ignored"),
             // Multi-moves where portage updated the old file
             ("dev-util/lldb", "llvm-core/lldb", "1st lldb rename"),
             ("dev-debug/lldb", "llvm-core/lldb", "2nd lldb rename"),
             // Weird cases
             ("duplicate/bar", "foo/bar", "duplicate update should prefer newest (no trace)"),
             ("conflict/foo", "foo/2024", "conflicting update should prefer newest (no trace)"),
             ("loop/from", "loop/final", "loops should prefer newest (trace \"ignore move...\")"),
             ("chain/v2", "chain/v3", "chain from new should be taken as-is (no trace)"),
             ("chain/v1",
              "chain/v3",
              "chain from old should point to new (trace \"using move...\")")]
        {
            let nvh = NameVersion::try_new(&format!("{have}-1.2.3")).unwrap();
            let nvw = NameVersion::try_new(&format!("{want}-1.2.3")).unwrap();
            assert_eq!(nvh.moved(&moves), nvw, "{why}");
        }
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
