//! PostScript fonts without an sfnt wrapper: Type 1 (PFA/PFB) and bare CFF.
//!
//! Both are converted in memory to an OpenType/CFF font when the face is opened, so every later
//! query (outlines, metrics, names, cmap) goes through the same code as any other CFF font. The
//! charstring interpreters are also used on their own for incremental fonts, whose glyphs are
//! supplied one by one by the client (Ghostscript).

use std::collections::HashMap;
use std::sync::OnceLock;

/// Path operation in font units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathOp {
    Move(f64, f64),
    Line(f64, f64),
    Curve(f64, f64, f64, f64, f64, f64),
}

/// Interpreted charstring.
#[derive(Debug, Clone, Default)]
pub struct PsGlyph {
    pub ops: Vec<PathOp>,
    pub width: f64,
}

/// `FontInfo` values reported through `FT_Get_PS_Font_Info` and the face record.
#[derive(Debug, Clone, Default)]
pub struct PsInfo {
    pub font_name: String,
    pub version: String,
    pub notice: String,
    pub full_name: String,
    pub family_name: String,
    pub weight: String,
    pub italic_angle: f64,
    pub fixed_pitch: bool,
    pub underline_position: i16,
    pub underline_thickness: i16,
}

/// Built-in encoding of the font (Adobe charmap).
#[derive(Debug, Clone)]
pub enum PsEncoding {
    Standard(Box<[u16; 256]>),
    Custom(Box<[u16; 256]>),
    /// ISOLatin1Encoding: served by the Unicode charmap.
    Latin1,
}

/// A PostScript font converted to OpenType/CFF.
pub struct PsFont {
    pub sfnt: Vec<u8>,
    /// Units per em of the font matrix. Ghostscript passes identity matrices (1 unit per em), which
    /// `head` cannot express.
    pub upem: u16,
    pub info: PsInfo,
    /// Type 1 when true, bare CFF otherwise.
    pub type1: bool,
    pub encoding: Option<PsEncoding>,
    /// CID-keyed CFF: glyphs are addressed by CID (index), 0xFFFF marks a CID without glyph.
    pub cid_to_gid: Option<Vec<u16>>,
    /// State needed to interpret charstrings supplied by the client.
    pub program: PsProgram,
}

/// Everything a charstring depends on besides its own bytes.
pub enum PsProgram {
    Type1(Type1Program),
    Type2(Type2Program),
}

#[derive(Debug, Clone, Default)]
pub struct Type1Program {
    subrs: Vec<Vec<u8>>,
    weights: Vec<f64>,
    /// FontMatrix divided by its vertical scale; identity for almost every font.
    matrix: [f64; 6],
}

#[derive(Debug, Clone, Default)]
pub struct Type2Program {
    global_subrs: Vec<Vec<u8>>,
    local_subrs: Vec<Vec<u8>>,
    default_width: f64,
    nominal_width: f64,
}

const MAX_SUBR_DEPTH: u32 = 16;
/// Operations allowed per glyph; malformed subroutine graphs stop here.
const MAX_STEPS: u32 = 200_000;

// ---------------------------------------------------------------------------------------------
// Glyph names
// ---------------------------------------------------------------------------------------------

/// Names of CFF standard strings 1 to 149, the glyphs of StandardEncoding in code order.
const STANDARD_NAMES: &str = "space exclam quotedbl numbersign dollar percent ampersand quoteright \
parenleft parenright asterisk plus comma hyphen period slash zero one two three four five six seven \
eight nine colon semicolon less equal greater question at A B C D E F G H I J K L M N O P Q R S T U V \
W X Y Z bracketleft backslash bracketright asciicircum underscore quoteleft a b c d e f g h i j k l m \
n o p q r s t u v w x y z braceleft bar braceright asciitilde exclamdown cent sterling fraction yen \
florin section currency quotesingle quotedblleft guillemotleft guilsinglleft guilsinglright fi fl \
endash dagger daggerdbl periodcentered paragraph bullet quotesinglbase quotedblbase quotedblright \
guillemotright ellipsis perthousand questiondown grave acute circumflex tilde macron breve dotaccent \
dieresis ring cedilla hungarumlaut ogonek caron emdash AE ordfeminine Lslash Oslash OE ordmasculine ae \
dotlessi lslash oslash oe germandbls";

/// Code ranges of StandardEncoding, consecutive in `STANDARD_NAMES`.
const STANDARD_RANGES: [(u8, u8); 16] = [
    (32, 126), (161, 175), (177, 180), (182, 189), (191, 191), (193, 200), (202, 203), (205, 208),
    (225, 225), (227, 227), (232, 235), (241, 241), (245, 245), (248, 251), (1, 0), (1, 0),
];

/// Glyph name of `code` in Adobe StandardEncoding.
pub fn standard_encoding_name(code: u8) -> Option<&'static str> {
    static TABLE: OnceLock<Vec<Option<&'static str>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![None; 256];
        let mut names = STANDARD_NAMES.split_ascii_whitespace();
        for (first, last) in STANDARD_RANGES {
            for code in first..=last {
                table[code as usize] = names.next();
            }
        }
        table
    })[code as usize]
}

/// Adobe Glyph List entries with a single code point.
fn glyph_list() -> &'static HashMap<&'static str, u32> {
    static LIST: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    LIST.get_or_init(|| {
        include_str!("../data/glyphlist.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let (name, code) = l.split_once(';')?;
                Some((name, u32::from_str_radix(code.trim(), 16).ok()?))
            })
            .collect()
    })
}

/// Unicode value of a glyph name (`uniXXXX`, `uXXXXXX`, Adobe Glyph List). The flag marks a
/// variant such as `a.alt`, used only when no plain glyph has the same value.
pub fn glyph_name_to_unicode(name: &str) -> Option<(u32, bool)> {
    let hex = |s: &str, min: usize, max: usize| -> Option<(u32, bool)> {
        let n = s.bytes().take(max).take_while(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b)).count();
        if n < min {
            return None;
        }
        match s.as_bytes().get(n) {
            None => Some((u32::from_str_radix(&s[..n], 16).ok()?, false)),
            Some(b'.') => Some((u32::from_str_radix(&s[..n], 16).ok()?, true)),
            _ => None,
        }
    };
    if let Some(v) = name.strip_prefix("uni").and_then(|r| hex(r, 4, 4)) {
        return Some(v);
    }
    if let Some(v) = name.strip_prefix('u').and_then(|r| hex(r, 4, 6)) {
        return Some(v);
    }
    match name.find('.') {
        Some(0) => None,
        Some(dot) => glyph_list().get(&name[..dot]).map(|&u| (u, true)),
        None => glyph_list().get(name).map(|&u| (u, false)),
    }
}

/// Unicode cmap synthesized from glyph names, sorted by code.
fn unicode_map(names: &[String]) -> Vec<(u32, u16)> {
    // Second code points FreeType gives to glyphs that commonly stand for two characters.
    const EXTRA: [(&str, u32); 10] = [
        ("Delta", 0x394), ("Omega", 0x3A9), ("fraction", 0x2215), ("hyphen", 0xAD), ("macron", 0x2C9),
        ("mu", 0x3BC), ("periodcentered", 0x2219), ("space", 0xA0), ("Tcommaaccent", 0x21A), ("tcommaaccent", 0x21B),
    ];
    let mut map: HashMap<u32, (bool, u16)> = HashMap::new();
    for (gid, name) in names.iter().enumerate() {
        if let Some((code, variant)) = glyph_name_to_unicode(name) {
            let entry = (variant, gid as u16);
            map.entry(code).and_modify(|e| *e = (*e).min(entry)).or_insert(entry);
        }
    }
    for (name, code) in EXTRA {
        if !map.contains_key(&code) {
            if let Some(gid) = names.iter().position(|n| n == name) {
                map.insert(code, (false, gid as u16));
            }
        }
    }
    let mut out: Vec<(u32, u16)> = map.into_iter().map(|(c, (_, g))| (c, g)).collect();
    out.sort_unstable();
    out
}

// ---------------------------------------------------------------------------------------------
// Type 1 parsing
// ---------------------------------------------------------------------------------------------

struct Type1Font {
    info: PsInfo,
    bbox: [f64; 4],
    upem: u16,
    encoding: Type1Encoding,
    glyphs: Vec<(String, Vec<u8>)>,
    program: Type1Program,
}

enum Type1Encoding {
    Standard,
    Latin1,
    Custom(Vec<(u8, String)>),
}

/// Adobe Type 1 decryption (`eexec` key 55665, charstring key 4330).
fn decrypt(data: &[u8], key: u16, skip: usize) -> Vec<u8> {
    let mut r = key;
    let mut out = Vec::with_capacity(data.len());
    for &c in data {
        out.push(c ^ (r >> 8) as u8);
        r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
    }
    out.drain(..skip.min(out.len()));
    out
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0)
}

fn is_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// PostScript tokenizer: names keep their slash, strings are returned with their parentheses.
struct Tokens<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Tokens<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        let d = self.data;
        loop {
            while self.pos < d.len() && is_space(d[self.pos]) {
                self.pos += 1;
            }
            if d.get(self.pos) != Some(&b'%') {
                break;
            }
            while self.pos < d.len() && d[self.pos] != b'\n' && d[self.pos] != b'\r' {
                self.pos += 1;
            }
        }
        let start = self.pos;
        let first = *d.get(start)?;
        self.pos += 1;
        match first {
            b'(' => {
                let mut depth = 1;
                while self.pos < d.len() && depth > 0 {
                    match d[self.pos] {
                        b'\\' => self.pos += 1,
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    self.pos += 1;
                }
                self.pos = self.pos.min(d.len());
            }
            b'/' => self.regular(),
            b if is_delimiter(b) => {}
            _ => self.regular(),
        }
        Some(&d[start..self.pos])
    }

    fn regular(&mut self) {
        while self.data.get(self.pos).is_some_and(|&b| !is_space(b) && !is_delimiter(b)) {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Option<f64> {
        parse_number(self.next()?)
    }

    fn string(&mut self) -> String {
        let save = self.pos;
        match self.next() {
            Some(t) if t.first() == Some(&b'(') && t.len() >= 2 => latin1(&t[1..t.len() - 1]),
            Some(t) if t.first() == Some(&b'/') => latin1(&t[1..]),
            _ => {
                self.pos = save;
                String::new()
            }
        }
    }

    /// Numbers of a `[...]` or `{...}` array.
    fn array(&mut self) -> Vec<f64> {
        let save = self.pos;
        if !matches!(self.next(), Some(b"[" | b"{")) {
            self.pos = save;
            return Vec::new();
        }
        let mut out = Vec::new();
        while let Some(t) = self.next() {
            match parse_number(t) {
                Some(v) => out.push(v),
                None => break,
            }
        }
        out
    }

    /// The bytes after an `RD`-like token: one separator, then `len` binary bytes.
    fn binary(&mut self, len: usize) -> Option<&'a [u8]> {
        self.next()?;
        let start = self.pos + 1;
        let bytes = self.data.get(start..start.checked_add(len)?)?;
        self.pos = start + len;
        Some(bytes)
    }
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).filter(|c| *c != '\0').collect()
}

fn parse_number(t: &[u8]) -> Option<f64> {
    let s = std::str::from_utf8(t).ok()?;
    if let Some((radix, digits)) = s.split_once('#') {
        let radix = radix.parse::<u32>().ok().filter(|r| (2..=36).contains(r))?;
        return i64::from_str_radix(digits, radix).ok().map(|v| v as f64);
    }
    if !s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    s.parse().ok()
}

/// Split the file into clear text and decrypted private portion.
fn split_type1(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut joined = Vec::new();
    let data = if data.first() == Some(&0x80) {
        let mut p = 0;
        while data.get(p) == Some(&0x80) && matches!(data.get(p + 1), Some(1 | 2)) {
            let len = u32::from_le_bytes(data.get(p + 2..p + 6)?.try_into().ok()?) as usize;
            let end = (p + 6).checked_add(len)?.min(data.len());
            joined.extend_from_slice(&data[p + 6..end]);
            p = end;
        }
        &joined[..]
    } else {
        data
    };
    // The `eexec` operator itself, not the word inside a comment or a string.
    let mut tokens = Tokens { data, pos: 0 };
    while let Some(t) = tokens.next() {
        if t == b"eexec" {
            break;
        }
    }
    let clear = data[..tokens.pos].to_vec();
    let mut start = tokens.pos;
    while data.get(start).is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) {
        start += 1;
    }
    let body = &data[start.min(data.len())..];
    if body.len() < 4 {
        return Some((clear, Vec::new()));
    }
    let private = if body[..4].iter().all(u8::is_ascii_hexdigit) {
        let mut nibbles = body.iter().filter(|b| !is_space(**b)).map_while(|b| (*b as char).to_digit(16));
        let mut bin = Vec::with_capacity(body.len() / 2);
        while let (Some(h), Some(l)) = (nibbles.next(), nibbles.next()) {
            bin.push((h << 4 | l) as u8);
        }
        decrypt(&bin, 55665, 4)
    } else {
        decrypt(body, 55665, 4)
    };
    Some((clear, private))
}

fn parse_type1(data: &[u8]) -> Option<Type1Font> {
    let (clear, private) = split_type1(data)?;
    let mut info = PsInfo::default();
    let mut bbox = [0.0; 4];
    let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
    let mut encoding = Type1Encoding::Standard;
    let mut weights = Vec::new();
    let mut is_type1 = false;

    let mut t = Tokens { data: &clear, pos: 0 };
    while let Some(tok) = t.next() {
        match tok {
            b"/FontType" => is_type1 = t.number() == Some(1.0),
            b"/FontName" => info.font_name = t.string(),
            b"/version" => info.version = t.string(),
            b"/Notice" => info.notice = t.string(),
            b"/FullName" => info.full_name = t.string(),
            b"/FamilyName" => info.family_name = t.string(),
            b"/Weight" => info.weight = t.string(),
            b"/ItalicAngle" => info.italic_angle = t.number().unwrap_or(0.0),
            b"/isFixedPitch" => info.fixed_pitch = t.next() == Some(b"true"),
            b"/UnderlinePosition" => info.underline_position = t.number().unwrap_or(0.0) as i16,
            b"/UnderlineThickness" => info.underline_thickness = t.number().unwrap_or(0.0) as i16,
            b"/WeightVector" => weights = t.array(),
            b"/FontMatrix" => {
                if let Ok(m) = <[f64; 6]>::try_from(t.array()) {
                    if m[3] != 0.0 {
                        matrix = m;
                    }
                }
            }
            b"/FontBBox" => {
                if let Ok(b) = <[f64; 4]>::try_from(t.array()) {
                    bbox = b;
                }
            }
            b"/Encoding" => match t.next() {
                Some(b"StandardEncoding") => encoding = Type1Encoding::Standard,
                Some(b"ISOLatin1Encoding") => encoding = Type1Encoding::Latin1,
                Some(b"[") => {
                    let mut entries = Vec::new();
                    for code in 0..=255u8 {
                        match t.next() {
                            Some(n) if n.first() == Some(&b'/') => entries.push((code, latin1(&n[1..]))),
                            _ => break,
                        }
                    }
                    encoding = Type1Encoding::Custom(entries);
                }
                Some(_) => {
                    let mut entries = Vec::new();
                    while let Some(tok) = t.next() {
                        match tok {
                            b"dup" => {
                                let (code, name) = (t.number(), t.next());
                                if let (Some(c), Some(n)) = (code, name) {
                                    if (0.0..256.0).contains(&c) && n.first() == Some(&b'/') {
                                        entries.push((c as u8, latin1(&n[1..])));
                                    }
                                }
                            }
                            b"def" | b"readonly" => break,
                            _ => {}
                        }
                    }
                    encoding = Type1Encoding::Custom(entries);
                }
                None => {}
            },
            _ => {}
        }
    }
    if !is_type1 && info.font_name.is_empty() {
        return None;
    }

    let mut len_iv = 4i32;
    let mut subrs: Vec<Vec<u8>> = Vec::new();
    let mut glyphs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut t = Tokens { data: &private, pos: 0 };
    let decode = |bytes: &[u8], len_iv: i32| {
        if len_iv < 0 { bytes.to_vec() } else { decrypt(bytes, 4330, len_iv as usize) }
    };
    while let Some(tok) = t.next() {
        match tok {
            b"/lenIV" => len_iv = t.number().unwrap_or(4.0) as i32,
            b"/Subrs" => {
                let Some(count) = t.number().filter(|c| (0.0..=65535.0).contains(c)) else { continue };
                // Synthetic fonts repeat the array; the first copy is the real one.
                let first = subrs.is_empty();
                if first {
                    subrs.resize(count as usize, Vec::new());
                }
                loop {
                    let save = t.pos;
                    match t.next() {
                        Some(b"dup") => {
                            let (Some(i), Some(len)) = (t.number(), t.number()) else { break };
                            let Some(bytes) = t.binary(len.max(0.0) as usize) else { break };
                            if first {
                                if let Some(s) = subrs.get_mut(i.max(0.0) as usize) {
                                    *s = decode(bytes, len_iv);
                                }
                            }
                        }
                        Some(b"array" | b"NP" | b"|" | b"noaccess" | b"put" | b"readonly") => {}
                        _ => {
                            t.pos = save;
                            break;
                        }
                    }
                }
            }
            b"/CharStrings" => {
                if t.number().is_none() {
                    continue;
                }
                let first = glyphs.is_empty();
                while let Some(tok) = t.next() {
                    if tok == b"end" || tok == b"def" {
                        // "def" closes the "dict dup begin" of some fonts before any glyph.
                        if tok == b"end" || !glyphs.is_empty() {
                            break;
                        }
                    }
                    if tok.first() == Some(&b'/') {
                        let Some(len) = t.number() else { continue };
                        let Some(bytes) = t.binary(len.max(0.0) as usize) else { break };
                        if first {
                            glyphs.push((latin1(&tok[1..]), decode(bytes, len_iv)));
                        }
                        // Skip ND here: "noaccess def" would end the dictionary.
                        let save = t.pos;
                        if t.next() == Some(b"noaccess") {
                            t.next();
                        } else {
                            t.pos = save;
                            t.next();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // FreeType keeps file order but swaps `.notdef` into slot 0, adding one when missing.
    match glyphs.iter().position(|(n, _)| n == ".notdef") {
        Some(i) => glyphs.swap(0, i),
        None if !glyphs.is_empty() => {
            // 0 500 hsbw endchar
            let first = std::mem::replace(&mut glyphs[0], (".notdef".into(), vec![0x8B, 0xF8, 0x88, 13, 14]));
            glyphs.push(first);
        }
        None => {}
    }
    glyphs.truncate(65535);

    let scale = matrix[3].abs();
    let upem = (1.0 / scale).round().clamp(1.0, 16384.0) as u16;
    Some(Type1Font {
        info,
        bbox,
        upem,
        encoding,
        glyphs,
        program: Type1Program { subrs, weights, matrix: matrix.map(|v| v / scale) },
    })
}

// ---------------------------------------------------------------------------------------------
// Type 1 charstrings
// ---------------------------------------------------------------------------------------------

/// Component of an accented character: its StandardEncoding code.
pub type SeacResolver<'a> = dyn FnMut(u8) -> Option<Vec<u8>> + 'a;

struct Type1Machine<'a> {
    program: &'a Type1Program,
    stack: Vec<f64>,
    ps_stack: Vec<f64>,
    ops: Vec<PathOp>,
    x: f64,
    y: f64,
    lsb: f64,
    width: f64,
    open: bool,
    flex: Option<Vec<(f64, f64)>>,
    steps: u32,
}

impl Type1Program {
    /// Interpret a decrypted charstring. `seac` supplies the components of accented characters.
    pub fn glyph(&self, code: &[u8], seac: &mut SeacResolver) -> Option<PsGlyph> {
        let mut m = Type1Machine {
            program: self,
            stack: Vec::new(),
            ps_stack: Vec::new(),
            ops: Vec::new(),
            x: 0.0,
            y: 0.0,
            lsb: 0.0,
            width: 0.0,
            open: false,
            flex: None,
            steps: 0,
        };
        m.run(code, 0, seac, false)?;
        let mut g = PsGlyph { ops: m.ops, width: m.width };
        let [a, b, c, d, e, f] = self.matrix;
        if [a, b, c, d, e, f] != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] && d != 0.0 {
            let t = |x: f64, y: f64| (a * x + c * y + e, b * x + d * y + f);
            for op in &mut g.ops {
                *op = match *op {
                    PathOp::Move(x, y) => {
                        let p = t(x, y);
                        PathOp::Move(p.0, p.1)
                    }
                    PathOp::Line(x, y) => {
                        let p = t(x, y);
                        PathOp::Line(p.0, p.1)
                    }
                    PathOp::Curve(x1, y1, x2, y2, x, y) => {
                        let (p, q, r) = (t(x1, y1), t(x2, y2), t(x, y));
                        PathOp::Curve(p.0, p.1, q.0, q.1, r.0, r.1)
                    }
                };
            }
            g.width *= a;
        }
        Some(g)
    }
}

impl Type1Machine<'_> {
    fn start(&mut self) {
        if !self.open {
            self.open = true;
            self.ops.push(PathOp::Move(self.x, self.y));
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        match &mut self.flex {
            Some(points) => points.push((self.x, self.y)),
            None => self.open = false,
        }
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        self.start();
        self.x += dx;
        self.y += dy;
        self.ops.push(PathOp::Line(self.x, self.y));
    }

    fn curve_by(&mut self, d: [f64; 6]) {
        self.start();
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        self.x = x2 + d[4];
        self.y = y2 + d[5];
        self.ops.push(PathOp::Curve(x1, y1, x2, y2, self.x, self.y));
    }

    /// Returns `Some(true)` once `endchar` (or `seac`) has finished the glyph.
    fn run(&mut self, code: &[u8], depth: u32, seac: &mut SeacResolver, component: bool) -> Option<bool> {
        if depth > MAX_SUBR_DEPTH {
            return None;
        }
        let mut i = 0;
        while i < code.len() {
            self.steps += 1;
            if self.steps > MAX_STEPS || self.stack.len() > 256 {
                return None;
            }
            let b = code[i];
            i += 1;
            if b >= 32 {
                let v = match b {
                    32..=246 => b as i32 - 139,
                    247..=250 => {
                        i += 1;
                        (b as i32 - 247) * 256 + *code.get(i - 1)? as i32 + 108
                    }
                    251..=254 => {
                        i += 1;
                        -(b as i32 - 251) * 256 - *code.get(i - 1)? as i32 - 108
                    }
                    _ => {
                        i += 4;
                        i32::from_be_bytes(code.get(i - 4..i)?.try_into().ok()?)
                    }
                };
                self.stack.push(v as f64);
                continue;
            }
            let n = self.stack.len();
            // The last `count` operands, like FreeType, which tolerates extra ones below.
            macro_rules! args {
                ($count:expr) => {{
                    let start = n.checked_sub($count)?;
                    <[f64; $count]>::try_from(&self.stack[start..]).ok()?
                }};
            }
            match b {
                1 | 3 => self.stack.clear(),
                4 => {
                    let [dy] = args!(1);
                    self.move_by(0.0, dy);
                    self.stack.clear();
                }
                5 => {
                    let [dx, dy] = args!(2);
                    self.line_by(dx, dy);
                    self.stack.clear();
                }
                6 => {
                    let [dx] = args!(1);
                    self.line_by(dx, 0.0);
                    self.stack.clear();
                }
                7 => {
                    let [dy] = args!(1);
                    self.line_by(0.0, dy);
                    self.stack.clear();
                }
                8 => {
                    let d = args!(6);
                    self.curve_by(d);
                    self.stack.clear();
                }
                9 => {
                    self.open = false;
                    self.stack.clear();
                }
                10 => {
                    let index = self.stack.pop()?;
                    let program = self.program;
                    let subr = program.subrs.get(index as usize).filter(|_| index >= 0.0)?;
                    if self.run(subr, depth + 1, seac, component)? {
                        return Some(true);
                    }
                }
                11 => return Some(false),
                13 => {
                    let [sbx, wx] = args!(2);
                    self.side_bearing(sbx, 0.0, wx, component);
                }
                14 => return Some(true),
                21 => {
                    let [dx, dy] = args!(2);
                    self.move_by(dx, dy);
                    self.stack.clear();
                }
                22 => {
                    let [dx] = args!(1);
                    self.move_by(dx, 0.0);
                    self.stack.clear();
                }
                30 => {
                    let [dy1, dx2, dy2, dx3] = args!(4);
                    self.curve_by([0.0, dy1, dx2, dy2, dx3, 0.0]);
                    self.stack.clear();
                }
                31 => {
                    let [dx1, dx2, dy2, dy3] = args!(4);
                    self.curve_by([dx1, 0.0, dx2, dy2, 0.0, dy3]);
                    self.stack.clear();
                }
                12 => {
                    let e = *code.get(i)?;
                    i += 1;
                    match e {
                        0..=2 => self.stack.clear(),
                        6 => {
                            let [asb, adx, ady, bchar, achar] = args!(5);
                            if component {
                                return None;
                            }
                            self.stack.clear();
                            let (base, accent) = (seac(bchar as u8)?, seac(achar as u8)?);
                            let origin = self.lsb + adx - asb;
                            self.component(&base, 0.0, 0.0, depth, seac)?;
                            let (lsb, width) = (self.lsb, self.width);
                            self.component(&accent, origin, ady, depth, seac)?;
                            self.lsb = lsb;
                            self.width = width;
                            return Some(true);
                        }
                        7 => {
                            let [sbx, sby, wx, _] = args!(4);
                            self.side_bearing(sbx, sby, wx, component);
                        }
                        12 => {
                            let [a, b] = args!(2);
                            self.stack.truncate(n - 2);
                            self.stack.push(if b != 0.0 { a / b } else { 0.0 });
                        }
                        16 => self.other_subr()?,
                        17 => {
                            let v = self.ps_stack.pop().unwrap_or(0.0);
                            self.stack.push(v);
                        }
                        33 => {
                            // Only meaningful after flex, where the point is already current.
                            self.stack.clear();
                        }
                        _ => return None,
                    }
                }
                // Unassigned operators are ignored together with their operands.
                _ => self.stack.clear(),
            }
        }
        Some(false)
    }

    fn side_bearing(&mut self, sbx: f64, sby: f64, wx: f64, component: bool) {
        self.lsb = sbx;
        self.width = wx;
        if component {
            self.x += sbx;
            self.y += sby;
        } else {
            self.x = sbx;
            self.y = sby;
        }
        self.stack.clear();
    }

    fn component(&mut self, code: &[u8], x: f64, y: f64, depth: u32, seac: &mut SeacResolver) -> Option<()> {
        self.x = x;
        self.y = y;
        self.open = false;
        self.flex = None;
        self.stack.clear();
        self.run(code, depth + 1, seac, true)?;
        self.stack.clear();
        Some(())
    }

    fn other_subr(&mut self) -> Option<()> {
        let index = self.stack.pop()? as i32;
        let count = self.stack.pop()?;
        if count < 0.0 || count as usize > self.stack.len() {
            return None;
        }
        let args = self.stack.split_off(self.stack.len() - count as usize);
        self.ps_stack.clear();
        match index {
            0 => {
                let points = self.flex.take()?;
                if points.len() < 7 {
                    return None;
                }
                self.start_flex(&points);
                let (x, y) = points[6];
                self.ps_stack.extend([y, x]);
            }
            1 => {
                self.start();
                self.flex = Some(Vec::with_capacity(7));
            }
            2 => {}
            14..=18 => {
                // Multiple Master blend: `results` base values, then the deltas of each result.
                let results = [1usize, 2, 3, 4, 6][(index - 14) as usize];
                let masters = self.program.weights.len();
                if masters == 0 || args.len() != results * masters {
                    return None;
                }
                let blended: Vec<f64> = (0..results)
                    .map(|r| {
                        let deltas = &args[results + r * (masters - 1)..][..masters - 1];
                        args[r] + deltas.iter().zip(&self.program.weights[1..]).map(|(d, w)| d * w).sum::<f64>()
                    })
                    .collect();
                self.ps_stack.extend(blended.into_iter().rev());
            }
            // Hint replacement (3) and unknown procedures hand their operands back.
            _ => self.ps_stack.extend(args.into_iter().rev()),
        }
        Some(())
    }

    /// The seven flex points: a reference point, then two curves.
    fn start_flex(&mut self, p: &[(f64, f64)]) {
        self.ops.push(PathOp::Curve(p[1].0, p[1].1, p[2].0, p[2].1, p[3].0, p[3].1));
        self.ops.push(PathOp::Curve(p[4].0, p[4].1, p[5].0, p[5].1, p[6].0, p[6].1));
    }
}

// ---------------------------------------------------------------------------------------------
// Type 2 charstrings
// ---------------------------------------------------------------------------------------------

struct Type2Machine<'a> {
    program: &'a Type2Program,
    stack: Vec<f64>,
    ops: Vec<PathOp>,
    x: f64,
    y: f64,
    width: Option<f64>,
    width_done: bool,
    stems: usize,
    transient: [f64; 32],
    steps: u32,
}

impl Type2Program {
    /// Interpret a Type 2 charstring. `seac` supplies the components of a deprecated accented
    /// `endchar`.
    pub fn glyph(&self, code: &[u8], seac: &mut SeacResolver) -> Option<PsGlyph> {
        let mut m = Type2Machine {
            program: self,
            stack: Vec::new(),
            ops: Vec::new(),
            x: 0.0,
            y: 0.0,
            width: None,
            width_done: false,
            stems: 0,
            transient: [0.0; 32],
            steps: 0,
        };
        m.run(code, 0, seac, false)?;
        let width = m.width.map_or(self.default_width, |w| w + self.nominal_width);
        Some(PsGlyph { ops: m.ops, width })
    }
}

impl Type2Machine<'_> {
    /// The first stack-clearing operator may carry the width below its own operands.
    fn take_width(&mut self, has_width: bool) {
        if !self.width_done {
            self.width_done = true;
            if has_width && !self.stack.is_empty() {
                self.width = Some(self.stack.remove(0));
            }
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.ops.push(PathOp::Move(self.x, self.y));
        self.stack.clear();
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.ops.push(PathOp::Line(self.x, self.y));
    }

    fn curve_by(&mut self, d: [f64; 6]) {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        self.x = x2 + d[4];
        self.y = y2 + d[5];
        self.ops.push(PathOp::Curve(x1, y1, x2, y2, self.x, self.y));
    }

    fn run(&mut self, code: &[u8], depth: u32, seac: &mut SeacResolver, component: bool) -> Option<bool> {
        if depth > MAX_SUBR_DEPTH {
            return None;
        }
        let mut i = 0;
        while i < code.len() {
            self.steps += 1;
            if self.steps > MAX_STEPS || self.stack.len() > 513 {
                return None;
            }
            let b = code[i];
            i += 1;
            match b {
                32..=246 => self.stack.push(b as f64 - 139.0),
                247..=250 => {
                    self.stack.push(((b as i32 - 247) * 256 + *code.get(i)? as i32 + 108) as f64);
                    i += 1;
                }
                251..=254 => {
                    self.stack.push((-(b as i32 - 251) * 256 - *code.get(i)? as i32 - 108) as f64);
                    i += 1;
                }
                255 => {
                    self.stack.push(i32::from_be_bytes(code.get(i..i + 4)?.try_into().ok()?) as f64 / 65536.0);
                    i += 4;
                }
                28 => {
                    self.stack.push(i16::from_be_bytes(code.get(i..i + 2)?.try_into().ok()?) as f64);
                    i += 2;
                }
                1 | 3 | 18 | 23 | 19 | 20 => {
                    self.take_width(self.stack.len() % 2 == 1);
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    if b == 19 || b == 20 {
                        i += self.stems.div_ceil(8);
                    }
                }
                21 => {
                    self.take_width(self.stack.len() > 2);
                    let &[dx, dy, ..] = &self.stack[..] else { return None };
                    self.move_by(dx, dy);
                }
                22 => {
                    self.take_width(self.stack.len() > 1);
                    let dx = *self.stack.first()?;
                    self.move_by(dx, 0.0);
                }
                4 => {
                    self.take_width(self.stack.len() > 1);
                    let dy = *self.stack.first()?;
                    self.move_by(0.0, dy);
                }
                5 => {
                    for d in std::mem::take(&mut self.stack).chunks_exact(2) {
                        self.line_by(d[0], d[1]);
                    }
                }
                6 | 7 => {
                    let mut horizontal = b == 6;
                    for d in std::mem::take(&mut self.stack) {
                        if horizontal { self.line_by(d, 0.0) } else { self.line_by(0.0, d) }
                        horizontal = !horizontal;
                    }
                }
                8 | 24 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut chunks = s.chunks_exact(6);
                    for d in &mut chunks {
                        self.curve_by(d.try_into().ok()?);
                    }
                    if b == 24 {
                        let &[dx, dy] = chunks.remainder() else { return None };
                        self.line_by(dx, dy);
                    }
                }
                25 => {
                    let s = std::mem::take(&mut self.stack);
                    let split = s.len().checked_sub(6)?;
                    for d in s[..split].chunks_exact(2) {
                        self.line_by(d[0], d[1]);
                    }
                    self.curve_by(s[split..].try_into().ok()?);
                }
                26 | 27 => {
                    let s = std::mem::take(&mut self.stack);
                    let odd = s.len() % 4 == 1;
                    let mut extra = if odd { s[0] } else { 0.0 };
                    for d in s[odd as usize..].chunks_exact(4) {
                        if b == 26 {
                            self.curve_by([extra, d[0], d[1], d[2], 0.0, d[3]]);
                        } else {
                            self.curve_by([d[0], extra, d[1], d[2], d[3], 0.0]);
                        }
                        extra = 0.0;
                    }
                }
                30 | 31 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut horizontal = b == 31;
                    let curves = s.len() / 4;
                    for (k, d) in s.chunks_exact(4).take(curves).enumerate() {
                        let last = if k + 1 == curves && s.len() % 4 == 1 { s[s.len() - 1] } else { 0.0 };
                        if horizontal {
                            self.curve_by([d[0], 0.0, d[1], d[2], last, d[3]]);
                        } else {
                            self.curve_by([0.0, d[0], d[1], d[2], d[3], last]);
                        }
                        horizontal = !horizontal;
                    }
                }
                10 | 29 => {
                    let program = self.program;
                    let subrs = if b == 10 { &program.local_subrs } else { &program.global_subrs };
                    let bias = if subrs.len() < 1240 { 107 } else if subrs.len() < 33900 { 1131 } else { 32768 };
                    let index = self.stack.pop()? as i64 + bias;
                    let subr = subrs.get(usize::try_from(index).ok()?)?;
                    if self.run(subr, depth + 1, seac, component)? {
                        return Some(true);
                    }
                }
                11 => return Some(false),
                14 => {
                    let n = self.stack.len();
                    self.take_width(n == 1 || n == 5);
                    if let &[adx, ady, bchar, achar] = &self.stack[..] {
                        if component {
                            return None;
                        }
                        let (base, accent) = (seac(bchar as u8)?, seac(achar as u8)?);
                        for (code, x, y) in [(base, 0.0, 0.0), (accent, adx, ady)] {
                            self.stack.clear();
                            self.stems = 0;
                            self.x = x;
                            self.y = y;
                            // Components carry their own width, which must not replace this one.
                            let width = self.width;
                            self.width_done = false;
                            self.run(&code, depth + 1, seac, true)?;
                            self.width = width;
                        }
                    }
                    self.stack.clear();
                    return Some(true);
                }
                12 => {
                    let e = *code.get(i)?;
                    i += 1;
                    self.escape(e)?;
                }
                _ => self.stack.clear(),
            }
        }
        Some(false)
    }

    fn escape(&mut self, op: u8) -> Option<()> {
        let pop = |s: &mut Vec<f64>| s.pop();
        match op {
            34 => {
                let [dx1, dx2, dy2, dx3, dx4, dx5, dx6] = <[f64; 7]>::try_from(self.stack.get(..7)?).ok()?;
                self.curve_by([dx1, 0.0, dx2, dy2, dx3, 0.0]);
                self.curve_by([dx4, 0.0, dx5, -dy2, dx6, 0.0]);
                self.stack.clear();
            }
            35 => {
                let s = std::mem::take(&mut self.stack);
                self.curve_by(s.get(..6)?.try_into().ok()?);
                self.curve_by(s.get(6..12)?.try_into().ok()?);
            }
            36 => {
                let [dx1, dy1, dx2, dy2, dx3, dx4, dx5, dy5, dx6] = <[f64; 9]>::try_from(self.stack.get(..9)?).ok()?;
                self.curve_by([dx1, dy1, dx2, dy2, dx3, 0.0]);
                self.curve_by([dx4, 0.0, dx5, dy5, dx6, -(dy1 + dy2 + dy5)]);
                self.stack.clear();
            }
            37 => {
                let s = std::mem::take(&mut self.stack);
                let d: [f64; 11] = s.get(..11)?.try_into().ok()?;
                let dx = d[0] + d[2] + d[4] + d[6] + d[8];
                let dy = d[1] + d[3] + d[5] + d[7] + d[9];
                self.curve_by([d[0], d[1], d[2], d[3], d[4], d[5]]);
                let (ex, ey) = if dx.abs() > dy.abs() { (d[10], -dy) } else { (-dx, d[10]) };
                self.curve_by([d[6], d[7], d[8], d[9], ex, ey]);
            }
            3 | 4 | 10 | 11 | 12 | 15 | 24 => {
                let (b, a) = (pop(&mut self.stack)?, pop(&mut self.stack)?);
                self.stack.push(match op {
                    3 => (a != 0.0 && b != 0.0) as u8 as f64,
                    4 => (a != 0.0 || b != 0.0) as u8 as f64,
                    10 => a + b,
                    11 => a - b,
                    12 if b == 0.0 => return None,
                    12 => a / b,
                    15 => (a == b) as u8 as f64,
                    _ => a * b,
                });
            }
            5 | 9 | 14 | 26 => {
                let a = pop(&mut self.stack)?;
                self.stack.push(match op {
                    5 => (a == 0.0) as u8 as f64,
                    9 => a.abs(),
                    14 => -a,
                    _ => a.max(0.0).sqrt(),
                });
            }
            18 => {
                pop(&mut self.stack)?;
            }
            20 => {
                let (index, v) = (pop(&mut self.stack)?, pop(&mut self.stack)?);
                *self.transient.get_mut(index as usize)? = v;
            }
            21 => {
                let index = pop(&mut self.stack)?;
                self.stack.push(*self.transient.get(index as usize)?);
            }
            22 => {
                let (v2, v1, s2, s1) =
                    (pop(&mut self.stack)?, pop(&mut self.stack)?, pop(&mut self.stack)?, pop(&mut self.stack)?);
                self.stack.push(if v1 <= v2 { s1 } else { s2 });
            }
            23 => self.stack.push(0.5),
            27 => {
                let a = *self.stack.last()?;
                self.stack.push(a);
            }
            28 => {
                let n = self.stack.len();
                if n < 2 {
                    return None;
                }
                self.stack.swap(n - 1, n - 2);
            }
            29 => {
                let index = pop(&mut self.stack)?.max(0.0) as usize;
                let v = *self.stack.get(self.stack.len().checked_sub(index + 1)?)?;
                self.stack.push(v);
            }
            30 => {
                let (j, n) = (pop(&mut self.stack)? as i64, pop(&mut self.stack)? as i64);
                let start = self.stack.len().checked_sub(usize::try_from(n).ok()?)?;
                if n > 0 {
                    self.stack[start..].rotate_right(j.rem_euclid(n) as usize);
                }
            }
            _ => self.stack.clear(),
        }
        Some(())
    }
}

// ---------------------------------------------------------------------------------------------
// CFF reading
// ---------------------------------------------------------------------------------------------

/// Objects of an INDEX and the offset just past it.
fn read_index(d: &[u8], pos: usize) -> Option<(Vec<&[u8]>, usize)> {
    let count = u16::from_be_bytes(d.get(pos..pos + 2)?.try_into().ok()?) as usize;
    if count == 0 {
        return Some((Vec::new(), pos + 2));
    }
    let size = *d.get(pos + 2)? as usize;
    if !(1..=4).contains(&size) {
        return None;
    }
    let offsets = d.get(pos + 3..pos + 3 + (count + 1) * size)?;
    let base = pos + 2 + (count + 1) * size;
    let at = |i: usize| offsets[i * size..(i + 1) * size].iter().fold(0usize, |v, &b| v << 8 | b as usize);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(d.get(base.checked_add(at(i))?..base.checked_add(at(i + 1))?)?);
    }
    Some((out, base.checked_add(at(count))?))
}

/// DICT operators (two-byte ones as 1200 + n) with their operands.
fn read_dict(d: &[u8]) -> Option<HashMap<u16, Vec<f64>>> {
    let mut out = HashMap::new();
    let mut args = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        i += 1;
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + *d.get(i - 1)? as u16
                } else {
                    b as u16
                };
                out.insert(op, std::mem::take(&mut args));
            }
            28 => {
                args.push(i16::from_be_bytes(d.get(i..i + 2)?.try_into().ok()?) as f64);
                i += 2;
            }
            29 => {
                args.push(i32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?) as f64);
                i += 4;
            }
            30 => {
                let mut s = String::new();
                'real: loop {
                    let byte = *d.get(i)?;
                    i += 1;
                    for n in [byte >> 4, byte & 15] {
                        match n {
                            0..=9 => s.push((b'0' + n) as char),
                            10 => s.push('.'),
                            11 => s.push('E'),
                            12 => s.push_str("E-"),
                            14 => s.push('-'),
                            _ => break 'real,
                        }
                    }
                }
                args.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => args.push(b as f64 - 139.0),
            247..=250 => {
                args.push(((b as i32 - 247) * 256 + *d.get(i)? as i32 + 108) as f64);
                i += 1;
            }
            251..=254 => {
                args.push((-(b as i32 - 251) * 256 - *d.get(i)? as i32 - 108) as f64);
                i += 1;
            }
            _ => {}
        }
    }
    Some(out)
}

fn owned(objects: Vec<&[u8]>) -> Vec<Vec<u8>> {
    objects.into_iter().map(<[u8]>::to_vec).collect()
}

/// Private DICT values that charstrings depend on.
fn read_private(cff: &[u8], dict: &HashMap<u16, Vec<f64>>, global_subrs: &[Vec<u8>]) -> Type2Program {
    let mut out = Type2Program { global_subrs: global_subrs.to_vec(), ..Default::default() };
    let Some(&[size, offset]) = dict.get(&18).map(Vec::as_slice) else { return out };
    let (size, offset) = (size.max(0.0) as usize, offset.max(0.0) as usize);
    let Some(private) = cff.get(offset..offset.saturating_add(size)).and_then(read_dict) else { return out };
    let first = |op: u16| private.get(&op).and_then(|v| v.first()).copied();
    out.default_width = first(20).unwrap_or(0.0);
    out.nominal_width = first(21).unwrap_or(0.0);
    if let Some(subrs) = first(19) {
        if let Some((objects, _)) = read_index(cff, offset + subrs.max(0.0) as usize) {
            out.local_subrs = owned(objects);
        }
    }
    out
}

fn convert_cff(cff: &[u8]) -> Option<PsFont> {
    let (names, pos) = read_index(cff, *cff.get(2)? as usize)?;
    let (top, pos) = read_index(cff, pos)?;
    let (strings, pos) = read_index(cff, pos)?;
    let (globals, _) = read_index(cff, pos)?;
    let globals = owned(globals);
    let top = read_dict(top.first()?)?;
    let number = |op: u16| top.get(&op).and_then(|v| v.first()).copied();
    let (charstrings, _) = read_index(cff, number(17)?.max(0.0) as usize)?;
    let table = ttf_parser::cff::Table::parse(cff)?;
    let num_glyphs = charstrings.len() as u16;
    let string = |op: u16| {
        // Standard strings below 391 never name a font.
        number(op)
            .and_then(|sid| strings.get((sid as usize).checked_sub(391)?).map(|s| latin1(s)))
            .unwrap_or_default()
    };

    let is_cid = top.contains_key(&1230);
    let mut matrix_scale = top.get(&1207).and_then(|m| m.get(3)).copied();
    let programs: Vec<Type2Program> = if is_cid {
        let (fonts, _) = read_index(cff, number(1236)?.max(0.0) as usize)?;
        let dicts: Vec<_> = fonts.into_iter().map(read_dict).collect::<Option<_>>()?;
        if matrix_scale.is_none() {
            matrix_scale = dicts.first().and_then(|d| d.get(&1207)).and_then(|m| m.get(3)).copied();
        }
        dicts.iter().map(|d| read_private(cff, d, &globals)).collect()
    } else {
        vec![read_private(cff, &top, &globals)]
    };
    let fd_select = if is_cid { read_fd_select(cff, number(1237)?.max(0.0) as usize, num_glyphs)? } else { Vec::new() };
    let widths: Vec<u16> = charstrings
        .iter()
        .enumerate()
        .map(|(gid, code)| {
            let program = programs.get(fd_select.get(gid).copied().unwrap_or(0) as usize);
            // Component widths are irrelevant: an empty charstring stands for them.
            let glyph = program.and_then(|p| p.glyph(code, &mut |_| Some(vec![14])));
            glyph.map_or(0, |g| g.width.round().clamp(0.0, 65535.0) as u16)
        })
        .collect();

    let mut cid_to_gid = None;
    let mut glyph_names = Vec::new();
    let mut encoding = None;
    if is_cid {
        let cids: Vec<u16> = (0..num_glyphs).map(|g| table.glyph_cid(ttf_parser::GlyphId(g)).unwrap_or(0)).collect();
        let mut map = vec![0xFFFF; cids.iter().copied().max().unwrap_or(0) as usize + 1];
        for (gid, &cid) in cids.iter().enumerate().rev() {
            map[cid as usize] = gid as u16;
        }
        cid_to_gid = Some(map);
    } else {
        glyph_names = (0..num_glyphs)
            .map(|g| table.glyph_name(ttf_parser::GlyphId(g)).unwrap_or("").to_string())
            .collect();
        let mut codes = Box::new([0u16; 256]);
        for code in 0..=255u8 {
            codes[code as usize] = table.glyph_index(code).map_or(0, |g| g.0);
        }
        encoding = Some(if number(16).unwrap_or(0.0) == 0.0 { PsEncoding::Standard(codes) } else { PsEncoding::Custom(codes) });
    }

    let bbox = top.get(&5).and_then(|b| <[f64; 4]>::try_from(b.as_slice()).ok()).unwrap_or([0.0; 4]);
    let upem = matrix_scale.filter(|s| *s != 0.0).map_or(1000.0, |s| (1.0 / s.abs()).round()).clamp(1.0, 16384.0) as u16;
    let mut info = PsInfo {
        font_name: names.first().map(|n| latin1(n)).unwrap_or_default(),
        version: string(0),
        notice: string(1),
        full_name: string(2),
        family_name: string(3),
        weight: string(4),
        italic_angle: number(1202).unwrap_or(0.0),
        fixed_pitch: number(1201).unwrap_or(0.0) != 0.0,
        underline_position: number(1203).unwrap_or(-100.0) as i16,
        underline_thickness: number(1204).unwrap_or(50.0) as i16,
    };
    if info.family_name.is_empty() {
        info.family_name = info.font_name.clone();
    }
    let sfnt = build_sfnt(cff, &info, upem, bbox, &widths, &unicode_map(&glyph_names));
    let program = PsProgram::Type2(programs.into_iter().next().unwrap_or_default());
    Some(PsFont { sfnt, upem, info, type1: false, encoding, cid_to_gid, program })
}

fn read_fd_select(cff: &[u8], pos: usize, num_glyphs: u16) -> Option<Vec<u8>> {
    let u16_at = |p: usize| Some(u16::from_be_bytes(cff.get(p..p + 2)?.try_into().ok()?));
    match *cff.get(pos)? {
        0 => cff.get(pos + 1..pos + 1 + num_glyphs as usize).map(<[u8]>::to_vec),
        3 => {
            let mut out = vec![0; num_glyphs as usize];
            for r in 0..u16_at(pos + 1)? as usize {
                let p = pos + 3 + r * 3;
                let (first, fd, next) = (u16_at(p)?, *cff.get(p + 2)?, u16_at(p + 3)?);
                out.get_mut(first as usize..(next.min(num_glyphs)) as usize)?.fill(fd);
            }
            Some(out)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// OpenType/CFF writing
// ---------------------------------------------------------------------------------------------

fn write_index<T: AsRef<[u8]>>(out: &mut Vec<u8>, objects: &[T]) {
    out.extend((objects.len() as u16).to_be_bytes());
    if objects.is_empty() {
        return;
    }
    out.push(4);
    let mut offset = 1u32;
    out.extend(offset.to_be_bytes());
    for o in objects {
        offset += o.as_ref().len() as u32;
        out.extend(offset.to_be_bytes());
    }
    for o in objects {
        out.extend_from_slice(o.as_ref());
    }
}

/// Type 2 number: integers when exact, 16.16 otherwise.
fn write_number(out: &mut Vec<u8>, v: i32) {
    let int = v >> 16;
    if v & 0xFFFF != 0 {
        out.push(255);
        out.extend(v.to_be_bytes());
    } else if (-107..=107).contains(&int) {
        out.push((int + 139) as u8);
    } else {
        out.push(28);
        out.extend((int as i16).to_be_bytes());
    }
}

/// Encode a glyph as a Type 2 charstring (default and nominal width 0).
fn encode_type2(glyph: &PsGlyph) -> Vec<u8> {
    let fixed = |v: f64| (v.clamp(-32000.0, 32000.0) * 65536.0).round() as i32;
    let mut out = Vec::new();
    let (mut x, mut y) = (0i32, 0i32);
    write_number(&mut out, fixed(glyph.width.round()));
    let mut to = |out: &mut Vec<u8>, px: f64, py: f64| {
        let (nx, ny) = (fixed(px), fixed(py));
        write_number(out, nx.wrapping_sub(x));
        write_number(out, ny.wrapping_sub(y));
        (x, y) = (nx, ny);
    };
    for op in &glyph.ops {
        match *op {
            PathOp::Move(px, py) => {
                to(&mut out, px, py);
                out.push(21);
            }
            PathOp::Line(px, py) => {
                to(&mut out, px, py);
                out.push(5);
            }
            PathOp::Curve(x1, y1, x2, y2, px, py) => {
                to(&mut out, x1, y1);
                to(&mut out, x2, y2);
                to(&mut out, px, py);
                out.push(8);
            }
        }
    }
    out.push(14);
    out
}

/// Name-keyed CFF with one charstring per glyph, every name in the String INDEX.
fn build_cff(font_name: &str, names: &[String], charstrings: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![1, 0, 4, 4];
    write_index(&mut out, &[if font_name.is_empty() { "Font" } else { font_name }]);
    // Top DICT: charset, CharStrings and Private as fixed-size 5-byte integers.
    const TOP_LEN: usize = 5 + 1 + 5 + 1 + 10 + 1;
    let strings = names.get(1..).unwrap_or(&[]);
    let mut tail = Vec::new();
    write_index(&mut tail, strings);
    write_index::<&[u8]>(&mut tail, &[]);
    let base = out.len() + 2 + 1 + 8 + TOP_LEN;
    let charset = base + tail.len();
    tail.push(0);
    for i in 0..strings.len() {
        tail.extend((391 + i as u16).to_be_bytes());
    }
    let char_strings = base + tail.len();
    write_index(&mut tail, charstrings);
    let private = base + tail.len();
    let mut top = Vec::with_capacity(TOP_LEN);
    let int = |top: &mut Vec<u8>, v: usize| {
        top.push(29);
        top.extend((v as u32).to_be_bytes());
    };
    int(&mut top, charset);
    top.push(15);
    int(&mut top, char_strings);
    top.push(17);
    // Private DICT: "0 defaultWidthX 0 nominalWidthX".
    int(&mut top, 4);
    int(&mut top, private);
    top.push(18);
    write_index(&mut out, &[top]);
    out.extend(tail);
    out.extend([139, 20, 139, 21]);
    out
}

/// Style name the way FreeType derives it: what the full name adds to the family name.
fn style_name(info: &PsInfo) -> String {
    let (mut full, mut family) = (info.full_name.bytes().peekable(), info.family_name.bytes().peekable());
    if info.full_name.is_empty() || info.family_name.is_empty() {
        return if info.weight.is_empty() { "Regular".into() } else { info.weight.clone() };
    }
    let mut same = true;
    let mut style = String::new();
    while let Some(&f) = full.peek() {
        match family.peek() {
            Some(&g) if f == g => {
                full.next();
                family.next();
            }
            _ if f == b' ' || f == b'-' => {
                full.next();
            }
            Some(b' ' | b'-') => {
                family.next();
            }
            next => {
                same = false;
                if next.is_none() {
                    style = full.by_ref().map(|b| b as char).collect();
                }
                break;
            }
        }
    }
    if same {
        "Regular".into()
    } else if !style.is_empty() {
        style
    } else if !info.weight.is_empty() {
        info.weight.clone()
    } else {
        "Regular".into()
    }
}

fn build_sfnt(cff: &[u8], info: &PsInfo, upem: u16, bbox: [f64; 4], widths: &[u16], cmap: &[(u32, u16)]) -> Vec<u8> {
    let be16 = |out: &mut Vec<u8>, v: i32| out.extend((v as i16).to_be_bytes());
    let clamp = |v: f64| v.clamp(-32768.0, 32767.0) as i32;
    let [x_min, y_min] = [clamp(bbox[0].floor()), clamp(bbox[1].floor())];
    let [x_max, y_max] = [clamp(bbox[2].ceil()), clamp(bbox[3].ceil())];
    let bold = matches!(info.weight.as_str(), "Bold" | "Black");
    let italic = info.italic_angle != 0.0;

    let mut head = Vec::new();
    head.extend([0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0x5F, 0x0F, 0x3C, 0xF5, 0, 0]);
    head.extend(upem.max(16).to_be_bytes());
    head.extend([0; 16]);
    for v in [x_min, y_min, x_max, y_max, bold as i32 | (italic as i32) << 1, 6, 2, 0, 0] {
        be16(&mut head, v);
    }

    // FreeType: line height is 1.2 times the bounding box height.
    let extent = y_max - y_min;
    let gap = (extent * 12 / 10).max(extent) - extent;
    let mut hhea = vec![0, 1, 0, 0];
    for v in [y_max, y_min, gap] {
        be16(&mut hhea, v);
    }
    hhea.extend(widths.iter().copied().max().unwrap_or(0).to_be_bytes());
    hhea.extend([0; 22]);
    hhea.extend((widths.len() as u16).to_be_bytes());

    let mut hmtx = Vec::with_capacity(widths.len() * 4);
    for w in widths {
        hmtx.extend(w.to_be_bytes());
        hmtx.extend([0, 0]);
    }

    let mut maxp = vec![0, 0, 0x50, 0];
    maxp.extend((widths.len() as u16).to_be_bytes());

    // cmap: one format 12 subtable.
    let mut table = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12, 0, 12, 0, 0];
    table.extend((16 + 12 * cmap.len() as u32).to_be_bytes());
    table.extend([0; 4]);
    table.extend((cmap.len() as u32).to_be_bytes());
    for &(code, gid) in cmap {
        table.extend(code.to_be_bytes());
        table.extend(code.to_be_bytes());
        table.extend((gid as u32).to_be_bytes());
    }

    let family = if info.family_name.is_empty() { &info.font_name } else { &info.family_name };
    let full = if info.full_name.is_empty() { &info.font_name } else { &info.full_name };
    let style = style_name(info);
    let mut name = vec![0, 0, 0, 4, 0, 6 + 4 * 12];
    let mut storage: Vec<u8> = Vec::new();
    for (id, value) in [(1u16, family), (2, &style), (4, full), (6, &info.font_name)] {
        let utf16: Vec<u8> = value.encode_utf16().flat_map(u16::to_be_bytes).take(65000 / 4).collect();
        for v in [3u16, 1, 0x409, id, utf16.len() as u16, storage.len() as u16] {
            name.extend(v.to_be_bytes());
        }
        storage.extend(utf16);
    }
    name.extend(storage);

    let mut post = vec![0, 3, 0, 0];
    post.extend(((info.italic_angle * 65536.0) as i32).to_be_bytes());
    be16(&mut post, info.underline_position as i32);
    be16(&mut post, info.underline_thickness as i32);
    post.extend((info.fixed_pitch as u32).to_be_bytes());
    post.extend([0; 16]);

    let tables: [(&[u8; 4], &[u8]); 8] = [
        (b"CFF ", cff), (b"cmap", &table), (b"head", &head), (b"hhea", &hhea), (b"hmtx", &hmtx), (b"maxp", &maxp),
        (b"name", &name), (b"post", &post),
    ];
    let mut out = b"OTTO".to_vec();
    out.extend([0, 8, 0, 128, 0, 3, 0, 0]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend_from_slice(tag);
        out.extend([0; 4]);
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn convert_type1(data: &[u8], incremental: bool) -> Option<PsFont> {
    let font = parse_type1(data)?;
    if font.glyphs.is_empty() && !incremental {
        return None;
    }
    let by_name: HashMap<&str, usize> = font.glyphs.iter().enumerate().rev().map(|(i, (n, _))| (n.as_str(), i)).collect();
    let mut names = Vec::with_capacity(font.glyphs.len());
    let mut widths = Vec::with_capacity(font.glyphs.len());
    let mut charstrings = Vec::with_capacity(font.glyphs.len());
    for (name, code) in &font.glyphs {
        let mut seac = |c: u8| by_name.get(standard_encoding_name(c)?).map(|&i| font.glyphs[i].1.clone());
        // A broken glyph is left empty instead of rejecting the whole font.
        let glyph = font.program.glyph(code, &mut seac).unwrap_or_default();
        names.push(name.clone());
        widths.push(glyph.width.round().clamp(0.0, 65535.0) as u16);
        charstrings.push(encode_type2(&glyph));
    }
    if names.is_empty() {
        names.push(".notdef".to_string());
        widths.push(0);
        charstrings.push(vec![14]);
    }

    let gid = |name: &str| by_name.get(name).map_or(0, |&i| i as u16);
    let encoding = match &font.encoding {
        Type1Encoding::Latin1 => PsEncoding::Latin1,
        Type1Encoding::Standard => {
            let mut codes = Box::new([0u16; 256]);
            for code in 0..=255u8 {
                codes[code as usize] = standard_encoding_name(code).map_or(0, gid);
            }
            PsEncoding::Standard(codes)
        }
        Type1Encoding::Custom(entries) => {
            let mut codes = Box::new([0u16; 256]);
            for (code, name) in entries {
                codes[*code as usize] = gid(name);
            }
            PsEncoding::Custom(codes)
        }
    };
    let cff = build_cff(&font.info.font_name, &names, &charstrings);
    let sfnt = build_sfnt(&cff, &font.info, font.upem, font.bbox, &widths, &unicode_map(&names));
    Some(PsFont {
        sfnt,
        upem: font.upem,
        info: font.info,
        type1: true,
        encoding: Some(encoding),
        cid_to_gid: None,
        program: PsProgram::Type1(font.program),
    })
}

/// Convert a Type 1 or bare CFF font. `None` when `data` is neither. With `incremental` the font
/// may lack glyphs: the client supplies their charstrings.
pub fn convert(data: &[u8], incremental: bool) -> Option<PsFont> {
    match data {
        [b'%', b'!', ..] | [0x80, 1, ..] => convert_type1(data, incremental),
        [1, _, header, 1..=4, ..] if *header >= 4 => convert_cff(data),
        _ => None,
    }
}

impl PsProgram {
    /// Interpret a charstring supplied by the client.
    pub fn glyph(&self, code: &[u8], seac: &mut SeacResolver) -> Option<PsGlyph> {
        match self {
            PsProgram::Type1(p) => p.glyph(code, seac),
            PsProgram::Type2(p) => p.glyph(code, seac),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_encoding_table_is_aligned() {
        assert_eq!(STANDARD_NAMES.split_ascii_whitespace().count(), 149);
        for (code, name) in [(b'A', "A"), (b'~', "asciitilde"), (174, "fi"), (200, "dieresis"), (251, "germandbls")] {
            assert_eq!(standard_encoding_name(code), Some(name));
        }
        assert_eq!(standard_encoding_name(128), None);
    }

    #[test]
    fn glyph_names_map_to_unicode() {
        assert_eq!(glyph_name_to_unicode("eacute"), Some((0xE9, false)));
        assert_eq!(glyph_name_to_unicode("a.alt"), Some((0x61, true)));
        assert_eq!(glyph_name_to_unicode("uni20AC"), Some((0x20AC, false)));
        assert_eq!(glyph_name_to_unicode("u1F600"), Some((0x1F600, false)));
        assert_eq!(glyph_name_to_unicode(".notdef"), None);
    }

    #[test]
    fn type1_flex_and_seac() {
        // Subrs 0-2 are the standard flex helpers.
        let program = Type1Program {
            subrs: vec![
                vec![142, 139, 12, 16, 12, 17, 12, 17, 12, 33, 11],
                vec![139, 140, 12, 16, 11],
                vec![139, 141, 12, 16, 11],
            ],
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            ..Default::default()
        };
        let n = |v: i32| (v + 139) as u8;
        let mut code = vec![n(10), n(100), 13, n(0), n(0), 21, n(1), 10];
        for (dx, dy) in [(0, 0), (10, 0), (10, 2), (10, 0), (10, 0), (10, -2), (10, 0)] {
            code.extend([n(dx), n(dy), 21, n(2), 10]);
        }
        code.extend([n(50), n(70), n(0), n(0), 10, 9, 14]);
        let g = program.glyph(&code, &mut |_| None).unwrap();
        assert_eq!(g.width, 100.0);
        assert_eq!(g.ops.len(), 3);
        assert_eq!(g.ops[2], PathOp::Curve(50.0, 2.0, 60.0, 0.0, 70.0, 0.0));

        // Accent with side bearing 5 placed at adx 30: origin 10 + 30 - 5.
        let base = vec![n(10), n(60), 13, n(1), 6, 14];
        let accent = vec![n(5), n(20), 13, n(1), 6, 14];
        let composite = vec![n(10), n(60), 13, n(5), n(30), n(40), n(65), n(66), 12, 6];
        let g = program.glyph(&composite, &mut |c| Some(if c == 65 { base.clone() } else { accent.clone() })).unwrap();
        assert_eq!(g.width, 60.0);
        assert_eq!(g.ops[2], PathOp::Move(40.0, 40.0));
    }

    #[test]
    fn malformed_fonts_are_rejected_without_panicking() {
        assert!(convert(b"%!PS-AdobeFont-1.0: X\n/FontType 1 def currentfile eexec abcd", false).is_none());
        assert!(convert(&[1, 0, 4, 1, 0, 1, 1, 1, 9], false).is_none());
        assert!(convert(&[0x80, 1, 255, 255, 255, 255], false).is_none());
        let path = "/usr/share/fonts/urw-base35/NimbusSans-Regular.t1";
        let Ok(font) = std::fs::read(path) else {
            eprintln!("SKIPPED: {path} not installed");
            return;
        };
        for len in (0..font.len()).step_by(997) {
            let _ = convert(&font[..len], false);
        }
        for i in (0..font.len()).step_by(1499) {
            let mut broken = font.clone();
            broken[i] ^= 0x55;
            let _ = convert(&broken, false);
        }
    }
}
