//! M6-b：下载记录存储 + 导入导出（兼容原版 `.bilidownexport`）。
//!
//! ## 为什么不是 SQLite
//!
//! 策划案里写的是 SQLite，实测后改为「JSONL + 原子追加」，理由：
//! 1. 记录量级是万级，顺序扫描 + `vid` 去重足够，SQL 的索引能力用不上；
//! 2. 少一个 C 依赖（`rusqlite` bundled 要编译 sqlite3，构建时间翻倍）；
//! 3. JSONL 是纯文本，用户能看到、能 diff、能手工修，排障成本低。
//!
//! 真正的兼容性要求只有一个：**能读写原版的导出文件**，这一点见 [`export_bilidown`]。
//!
//! ## 原版导出格式（逆向后确认）
//!
//! ```js
//! Ea = 54                                   // XOR 密钥
//! za()  → JSON.stringify({downloaded: [...]}, null, 2)
//! Ua(t) → t.split("").map(c => String.fromCharCode(c.charCodeAt(0) ^ 54)).join("")
//! writeFile(desktop, `bilidown_export_<YYYY-MM-DD HHmmss>.bilidownexport`, Ua(json))
//! ```
//!
//! 关键细节：JS 的 `split("")` 与 `charCodeAt` 都以 **UTF-16 码元**为单位，
//! 因此逐码元 XOR(54)，再用 UTF-8 写盘。Rust 侧必须同样按 `u16` 处理，
//! 否则中文标题（BMP 内）会与 JS 结果不一致。
//!
//! 记录字段：`uid/upname/title/pic/bv/path/downDate/type/vid`，其中 `vid` 唯一；
//! 原版导入时会 `delete t.id`（自增主键不迁移），我们也只保留这 9 个字段。

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// 原版导出文件的 XOR 密钥（`Ea = 54`）。
pub const XOR_KEY: u16 = 54;

/// 一条下载记录。
///
/// 字段名必须与 IndexedDB 表 `downloaded` 完全一致，否则导入原版文件会丢字段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedRecord {
    #[serde(default)]
    pub uid: String,
    #[serde(default)]
    pub upname: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pic: String,
    #[serde(default)]
    pub bv: String,
    /// 下载后所在目录（原版存 `downloadFolder`）。
    #[serde(default)]
    pub path: String,
    /// `YYYY-MM-DD HH:mm:ss`。
    #[serde(default)]
    pub down_date: String,
    /// 原版固定写空串，保留字段以维持格式一致。
    #[serde(default, rename = "type")]
    pub kind: String,
    /// 唯一键：`<bvid>-<cid>`。
    #[serde(default)]
    pub vid: String,
    /// 本地历史扩展字段：下载产物（媒体文件）的完整路径，用于「定位文件」。
    ///
    /// 只写入本地 `history.jsonl`，**不进入** `.bilidownexport` 导出文件，
    /// 以保持与原版的 9 字段格式完全兼容（见 [`export_bilidown`]）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
}

impl DownloadedRecord {
    /// 用视频信息 + 落盘目录构造记录。
    pub fn new(
        uid: u64,
        upname: &str,
        title: &str,
        pic: &str,
        bv: &str,
        path: &Path,
        vid: &str,
    ) -> Self {
        Self {
            uid: uid.to_string(),
            upname: upname.to_string(),
            title: title.to_string(),
            pic: pic.to_string(),
            bv: bv.to_string(),
            path: path.display().to_string(),
            down_date: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            kind: String::new(),
            vid: vid.to_string(),
            file: String::new(),
        }
    }

    /// 记录下载产物文件路径（用于「定位文件」）。
    pub fn with_file(mut self, file: &Path) -> Self {
        self.file = file.display().to_string();
        self
    }
}

/// 下载历史（JSONL：每行一条记录）。
#[derive(Debug, Clone, Default)]
pub struct History {
    pub records: Vec<DownloadedRecord>,
    path: PathBuf,
}

impl History {
    /// 历史文件默认路径：配置目录下的 `history.jsonl`。
    ///
    /// 与配置同目录，绿色版把配置搬到 U 盘时历史一起走。
    pub fn default_path() -> PathBuf {
        let cfg = bili_core::Config::default_path();
        cfg.with_file_name("history.jsonl")
    }

    /// 从指定路径读取；文件不存在视为空历史。
    pub fn load_from(path: &Path) -> Result<Self> {
        let mut records = Vec::new();
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("读取历史失败: {}", path.display()))?;
            // 用户可能用记事本 / Excel 改过历史，那类工具会写 UTF-8 BOM。
            // 不剥掉的话第一行 JSON 解析必失败（"expected value at line 1 column 1"）。
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            for (i, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<DownloadedRecord>(line) {
                    Ok(r) => records.push(r),
                    // 单行损坏不该让整个历史打不开：跳过并提示行号。
                    Err(e) => eprintln!("⚠ 历史第 {} 行解析失败，已跳过: {e}", i + 1),
                }
            }
        }
        Ok(Self { records, path: path.to_path_buf() })
    }

    /// 从默认路径读取。
    pub fn load() -> Result<Self> {
        let primary = Self::default_path();
        // 显式指定了 `BILIDOWN_CONFIG_DIR` 就不能再去程序目录找：
        // 该变量的语义是「所有数据都放这里」，多实例/便携场景下
        // 回退会读到另一个实例的历史，比读不到更糟。
        if env_dir_explicit() {
            return Self::load_from(&primary);
        }
        // 未显式指定时与 `Config::load_robust` 保持一致：默认位置没有
        // 就看绿色版位置，免得「配置写了程序目录、历史却读不到」。
        if primary.exists() {
            return Self::load_from(&primary);
        }
        if let Some(fallback) = Self::portable_path() {
            if fallback.exists() {
                return Self::load_from(&fallback);
            }
        }
        Self::load_from(&primary)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 可执行文件同目录下的 `history.jsonl`（绿色版位置）。
    pub fn portable_path() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.join("history.jsonl"))
    }

    /// 是否允许回退到程序目录。
    ///
    /// 显式设了 `BILIDOWN_CONFIG_DIR` 就不允许：那是用户点名的位置。
    fn may_fallback() -> bool {
        !env_dir_explicit()
    }

    /// 追加一条记录并落盘（追加写，不重写整个文件）。
    ///
    /// 已存在相同 `vid` 时跳过，返回 `false`。
    pub fn append(&mut self, record: DownloadedRecord) -> Result<bool> {
        if !record.vid.is_empty() && self.records.iter().any(|r| r.vid == record.vid) {
            return Ok(false);
        }
        let line = serde_json::to_string(&record)?;
        let mut f = match Self::open_append(&self.path) {
            Ok(f) => f,
            Err(e) => {
                // 默认位置不可写（权限受限 / 只读介质）时回退到程序目录，
                // 否则用户每下载一次就要看一次失败提示。
                match Self::portable_path().filter(|_| Self::may_fallback()) {
                    Some(fb) if fb != self.path => {
                        let f = Self::open_append(&fb).with_context(|| {
                            format!(
                                "默认位置写入失败（{e}），回退到 {} 也失败",
                                fb.display()
                            )
                        })?;
                        self.path = fb;
                        f
                    }
                    _ => return Err(e),
                }
            }
        };
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all().ok();
        self.records.push(record);
        Ok(true)
    }

    /// 以追加模式打开（必要时建目录）。
    ///
    /// 追加 + 单行一次 write：崩溃最多丢最后一行，不会毁掉整个历史。
    fn open_append(path: &Path) -> Result<std::fs::File> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("打开历史失败: {}", path.display()))
    }

    /// 批量合并（导入用）：按 `vid` 去重，返回新增条数。
    pub fn merge(&mut self, incoming: Vec<DownloadedRecord>) -> Result<usize> {
        let mut added = 0;
        for r in incoming {
            if self.append(r)? {
                added += 1;
            }
        }
        Ok(added)
    }

    /// 新增或更新（按 `vid`）：同一集重新下载（不同画质/位置）时更新为最新记录，
    /// 原记录的位置被替换而不是丢弃。返回 `true` 表示是新增记录。
    pub fn upsert(&mut self, record: DownloadedRecord) -> Result<bool> {
        if !record.vid.is_empty() {
            if let Some(pos) = self.records.iter().position(|r| r.vid == record.vid) {
                let mut updated = record;
                // 旧记录没有 file（旧版本写入）而本次没有产物路径时，保留旧值。
                if updated.file.is_empty() {
                    updated.file = self.records[pos].file.clone();
                }
                self.records[pos] = updated;
                self.save_all()?;
                return Ok(false);
            }
        }
        self.append(record)?;
        Ok(true)
    }

    /// 删除一条记录（按 `vid`），**不删除磁盘上的下载文件**。
    /// 返回是否确有记录被删除。
    pub fn remove_by_vid(&mut self, vid: &str) -> Result<bool> {
        let before = self.records.len();
        self.records.retain(|r| r.vid != vid);
        if self.records.len() == before {
            return Ok(false);
        }
        self.save_all()?;
        Ok(true)
    }

    /// 把当前记录整体重写为 JSONL（临时文件 + rename，避免半截文件）。
    fn save_all(&mut self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut text = String::new();
        for r in &self.records {
            text.push_str(&serde_json::to_string(r)?);
            text.push('\n');
        }
        let tmp = self.path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, text.as_bytes())
            .with_context(|| format!("写入历史失败: {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("替换历史文件失败: {}", self.path.display()))?;
        Ok(())
    }
}

/// 把记录列表编码成原版兼容的 `.bilidownexport` 文本。
///
/// 输出 = `{"downloaded":[...]}`（2 空格缩进）+ 逐 UTF-16 码元 XOR(54)。
pub fn export_bilidown(records: &[DownloadedRecord]) -> Result<String> {
    // 原版只认识 9 个字段；本地扩展字段 file 不进导出文件。
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExportRecord<'a> {
        uid: &'a str,
        upname: &'a str,
        title: &'a str,
        pic: &'a str,
        bv: &'a str,
        path: &'a str,
        down_date: &'a str,
        #[serde(rename = "type")]
        kind: &'a str,
        vid: &'a str,
    }
    let exported: Vec<ExportRecord> = records
        .iter()
        .map(|r| ExportRecord {
            uid: &r.uid,
            upname: &r.upname,
            title: &r.title,
            pic: &r.pic,
            bv: &r.bv,
            path: &r.path,
            down_date: &r.down_date,
            kind: &r.kind,
            vid: &r.vid,
        })
        .collect();
    #[derive(Serialize)]
    struct Payload<'a> {
        downloaded: &'a [ExportRecord<'a>],
    }
    let json = serde_json::to_string_pretty(&Payload { downloaded: &exported })?;
    Ok(xor_utf16(&json, XOR_KEY))
}

/// 解析原版 `.bilidownexport` 文本（自动去掉 `id` 字段）。
pub fn import_bilidown(text: &str) -> Result<Vec<DownloadedRecord>> {
    // 导出文件是 XOR 后的密文，正常不会带 BOM；但用户常先用记事本
    // 打开看一眼再导入，另存就会加上 BOM，XOR 之后彻底乱掉。
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let json = xor_utf16(text, XOR_KEY);
    let value: serde_json::Value = serde_json::from_str(&json)
        .context("解析失败：不是 bilidown 导出的文件，或内容已损坏")?;
    let arr = value
        .get("downloaded")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("文件中没有 downloaded 数组"))?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let mut obj = item.clone();
        // 原版导入时 delete t.id：自增主键跨库没有意义，还可能撞车。
        if let Some(map) = obj.as_object_mut() {
            map.remove("id");
        }
        out.push(serde_json::from_value(obj).context("记录字段格式不符")?);
    }
    Ok(out)
}

/// 逐 UTF-16 码元 XOR。XOR 是对合的（再 XOR 一次即还原）。
fn xor_utf16(text: &str, key: u16) -> String {
    let units: Vec<u16> = text.encode_utf16().map(|u| u ^ key).collect();
    // XOR 只翻低位，不会产生未配对代理项，因此 lossy 解码不会丢字符。
    String::from_utf16_lossy(&units)
}

/// `BILIDOWN_CONFIG_DIR` 是否被显式设成了非空值。
///
/// 空字符串（`$env:X = ""` 或残留配置）等同于没设：否则 `PathBuf::from("")`
/// 会拼出相对路径，历史文件散落到当前工作目录。
fn env_dir_explicit() -> bool {
    matches!(std::env::var("BILIDOWN_CONFIG_DIR"), Ok(v) if !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(vid: &str, title: &str) -> DownloadedRecord {
        DownloadedRecord {
            uid: "42".into(),
            upname: "UP主".into(),
            title: title.into(),
            pic: "http://i0.hdslb.com/a.jpg".into(),
            bv: "BV1xx411c7mD".into(),
            path: r"D:\下载\UP主".into(),
            down_date: "2024-01-02 03:04:05".into(),
            kind: String::new(),
            vid: vid.into(),
            file: String::new(),
        }
    }

    #[test]
    fn xor_is_involutive() {
        let s = r#"{"downloaded":[{"title":"中文标题 🎬"}]}"#;
        let enc = xor_utf16(s, XOR_KEY);
        assert_ne!(enc, s, "加密后必须与原文不同");
        assert_eq!(xor_utf16(&enc, XOR_KEY), s, "XOR 两次应还原");
    }

    #[test]
    fn xor_matches_js_semantics() {
        // JS: "A".charCodeAt(0) ^ 54 = 65 ^ 54 = 119 = 'w'
        assert_eq!(xor_utf16("A", XOR_KEY), "w");
        // '中' = 0x4E2D ^ 0x36 = 0x4E1B
        assert_eq!(xor_utf16("中", XOR_KEY), "\u{4e1b}");
    }

    #[test]
    fn export_import_roundtrip() {
        let records = vec![rec("BV1-a", "标题一"), rec("BV2-b", "标题二")];
        let text = export_bilidown(&records).unwrap();
        // 导出内容不应是可读 JSON（已加密）
        assert!(!text.contains("\"downloaded\""), "导出内容必须是加密的");
        let back = import_bilidown(&text).unwrap();
        assert_eq!(back, records);
    }

    #[test]
    fn import_strips_self_increment_id() {
        // 原版导出的每条记录带 id，导入必须忽略它，否则反序列化会失败。
        let json = r#"{"downloaded":[{"id":7,"uid":"1","upname":"u","title":"t","pic":"p","bv":"BV1","path":"d","downDate":"2024-01-01 00:00:00","type":"","vid":"BV1-2"}]}"#;
        let enc = xor_utf16(json, XOR_KEY);
        let recs = import_bilidown(&enc).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].vid, "BV1-2");
        assert_eq!(recs[0].down_date, "2024-01-01 00:00:00");
    }

    #[test]
    fn import_rejects_plain_json() {
        // 未加密的 JSON 解出来是乱码，必须报错而不是静默得到空历史。
        let err = import_bilidown(r#"{"downloaded":[]}"#).unwrap_err();
        assert!(err.to_string().contains("不是 bilidown 导出的文件"), "got: {err}");
    }

    /// 用户用记事本「看一眼再保存」会给导出文件加 BOM；
    /// 不剥掉的话 XOR 出来是乱码，报「内容已损坏」——其实是好文件。
    #[test]
    fn import_tolerates_utf8_bom() {
        let enc = export_bilidown(&[rec("BV1xx-1", "带BOM")]).unwrap();
        let with_bom = format!("\u{feff}{enc}");
        let got = import_bilidown(&with_bom).expect("带 BOM 的导出文件应当能导入");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "带BOM");
    }

    #[test]
    fn history_append_dedups_by_vid() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("history-dedup");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let _ = std::fs::remove_file(&path);

        let mut h = History::load_from(&path).unwrap();
        assert!(h.append(rec("A-1", "标题")).unwrap());
        assert!(!h.append(rec("A-1", "标题")).unwrap(), "同 vid 必须去重");
        assert!(h.append(rec("B-2", "另一个")).unwrap());
        assert_eq!(h.records.len(), 2);

        // 重新载入应看到 2 条（追加已落盘）
        let h2 = History::load_from(&path).unwrap();
        assert_eq!(h2.records.len(), 2);
        assert_eq!(h2.records[1].vid, "B-2");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_skips_broken_line() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("history-broken");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let good = serde_json::to_string(&rec("A-1", "好")).unwrap();
        std::fs::write(&path, format!("{good}\n{{坏行\n")).unwrap();

        let h = History::load_from(&path).unwrap();
        assert_eq!(h.records.len(), 1, "坏行应跳过，好行保留");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_tolerates_utf8_bom() {
        // 记事本写出的 UTF-8 BOM 不能让第一行记录丢失。
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("history-bom");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let good = serde_json::to_string(&rec("A-1", "带BOM")).unwrap();
        std::fs::write(&path, format!("\u{feff}{good}\n")).unwrap();

        let h = History::load_from(&path).unwrap();
        assert_eq!(h.records.len(), 1, "BOM 不该导致首行丢失");
        assert_eq!(h.records[0].title, "带BOM");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_upsert_replaces_same_vid_and_keeps_order() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("history-upsert");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let _ = std::fs::remove_file(&path);

        let mut h = History::load_from(&path).unwrap();
        assert!(h.upsert(rec("A-1", "旧标题")).unwrap(), "首次应新增");
        assert!(h.upsert(rec("B-2", "另一集")).unwrap());
        let mut newer = rec("A-1", "新标题");
        newer.path = r"D:\下载\新位置".into();
        newer.file = r"D:\下载\新位置\A.mp4".into();
        assert!(!h.upsert(newer).unwrap(), "同 vid 应更新而不是新增");
        assert_eq!(h.records.len(), 2);
        assert_eq!(h.records[0].title, "新标题", "顺序保持且内容更新");
        assert_eq!(h.records[0].file, r"D:\下载\新位置\A.mp4");

        let h2 = History::load_from(&path).unwrap();
        assert_eq!(h2.records.len(), 2);
        assert_eq!(h2.records[0].title, "新标题", "更新已落盘");
        assert_eq!(h2.records[0].path, r"D:\下载\新位置");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_remove_by_vid_rewrites_file() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("history-remove");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let _ = std::fs::remove_file(&path);

        let mut h = History::load_from(&path).unwrap();
        h.append(rec("A-1", "一")).unwrap();
        h.append(rec("B-2", "二")).unwrap();
        assert!(h.remove_by_vid("A-1").unwrap());
        assert!(!h.remove_by_vid("A-1").unwrap(), "重复删除返回 false");
        assert_eq!(h.records.len(), 1);

        let h2 = History::load_from(&path).unwrap();
        assert_eq!(h2.records.len(), 1);
        assert_eq!(h2.records[0].vid, "B-2", "删除结果应持久化");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn export_omits_local_file_field() {
        // 原版导出文件只能有 9 个字段；本地扩展的 file 路径绝不能泄漏进去。
        let mut r = rec("A-1", "标题");
        r.file = r"D:\下载\A.mp4".into();
        let text = export_bilidown(&[r]).unwrap();
        let json = xor_utf16(&text, XOR_KEY);
        assert!(!json.contains("\"file\""), "导出文件不应包含 file 字段: {json}");
        assert!(json.contains("\"downDate\""));
        let back = import_bilidown(&text).unwrap();
        assert_eq!(back.len(), 1);
        assert!(back[0].file.is_empty());
    }
}
