use emlop_lib::ArgError;

/// Wrapper for `&str` containing non-displayable ansi control chars
pub struct AnsiStr {
    pub val: &'static str,
    /// Visible len excluding control chars
    pub len: usize,
}
impl crate::table::Disp for AnsiStr {
    fn out(&self, buf: &mut Vec<u8>, _conf: &crate::config::Conf) -> usize {
        buf.extend_from_slice(self.val.as_bytes());
        self.len
    }
}


/// Struct to hold themable colors
///
/// They are parsed at runtime, but leaked to simplify lifetimes for downstream.
pub struct Theme {
    pub pkg: AnsiStr,
    pub binpkg: AnsiStr,
    pub merge: AnsiStr,
    pub binmerge: AnsiStr,
    pub unmerge: AnsiStr,
    pub sync: AnsiStr,
    pub date: AnsiStr,
    pub dur: AnsiStr,
    pub cnt: AnsiStr,
    pub qmark: AnsiStr,
    pub skip: AnsiStr,
    pub clr: AnsiStr,
    pub ln: &'static [u8],
}
impl Theme {
    pub const fn color() -> Self {
        Self { pkg: AnsiStr { val: "\x1B[1;32m", len: 0 },
               binpkg: AnsiStr { val: "\x1B[0;32m", len: 0 },
               merge: AnsiStr { val: "\x1B[1;32m", len: 0 },
               binmerge: AnsiStr { val: "\x1B[0;32m", len: 0 },
               unmerge: AnsiStr { val: "\x1B[1;31m", len: 0 },
               sync: AnsiStr { val: "\x1B[1;36m", len: 0 },
               date: AnsiStr { val: "\x1B[0m", len: 0 },
               dur: AnsiStr { val: "\x1B[1;35m", len: 0 },
               cnt: AnsiStr { val: "\x1B[0;33m", len: 0 },
               qmark: AnsiStr { val: "\x1B[0m", len: 0 },
               skip: AnsiStr { val: "\x1B[3;37m", len: 0 },
               clr: AnsiStr { val: "\x1B[m", len: 0 },
               ln: b"\x1B[m\n" }
    }
    pub const fn nocolor() -> Self {
        Self { pkg: AnsiStr { val: "", len: 0 },
               binpkg: AnsiStr { val: "", len: 0 },
               merge: AnsiStr { val: ">>> ", len: 4 },
               binmerge: AnsiStr { val: ">>> ", len: 4 },
               unmerge: AnsiStr { val: "<<< ", len: 4 },
               sync: AnsiStr { val: "", len: 0 },
               date: AnsiStr { val: "", len: 0 },
               dur: AnsiStr { val: "", len: 0 },
               cnt: AnsiStr { val: "", len: 0 },
               qmark: AnsiStr { val: "", len: 0 },
               skip: AnsiStr { val: "", len: 0 },
               clr: AnsiStr { val: "", len: 0 },
               ln: b"\n" }
    }
    /// Parse "(&lt;field>:&lt;SGR> )+" string to update Self's fields
    ///
    /// &lt;Field> must match a known set, and &lt;SGR> is just checked for valid chars
    pub fn update(mut self, kvs: Option<&String>, src: &'static str) -> Result<Self, ArgError> {
        if let Some(kvs) = kvs {
            for kv in kvs.split_whitespace() {
                let (k, v) =
                    kv.split_once(':').ok_or(ArgError::new(kv, src).msg("Expected <key>:<SGR>"))?;
                if v.chars().any(|c| !"0123456789;".contains(c)) {
                    return Err(ArgError::new(kv, src).msg("Unexpected chars in Ansi SGR sequence"));
                }
                let val = format!("\x1B[{v}m");
                match k {
                    "merge" => {
                        self.pkg.val = val.leak();
                        self.merge.val = self.pkg.val;
                    },
                    "binmerge" => {
                        self.binpkg.val = val.leak();
                        self.binmerge.val = self.binpkg.val;
                    },
                    "unmerge" => self.unmerge.val = val.leak(),
                    "sync" => self.sync.val = val.leak(),
                    "date" => self.date.val = val.leak(),
                    "duration" => self.dur.val = val.leak(),
                    "count" => self.cnt.val = val.leak(),
                    "qmark" => self.qmark.val = val.leak(),
                    "skip" => self.skip.val = val.leak(),
                    _ => {
                        let p = "merge binmerge unmerge sync date duration count qmark skip";
                        return Err(ArgError::new(kv, src).msg("Unexpected key").pos(p));
                    },
                }
            }
        }
        Ok(self)
    }
}
