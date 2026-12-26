//! 媒体库：按扩展名七类归类、索引查询、系统调用打开。
//!
//! 索引存储在与消息历史相同的 SQLite 数据库中，不额外引入服务。
//! 分类只依赖扩展名，不读取文件内容，避免扫描大型目录时产生 I/O 压力。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaCategory {
    Image,
    Video,
    Audio,
    Archive,
    Document,
    Apk,
    Other,
}

impl MediaCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Archive => "压缩包",
            Self::Document => "文档",
            Self::Apk => "安装包",
            Self::Other => "其他",
        }
    }

    pub fn from_ext(ext: &str) -> Self {
        let ext = ext.to_ascii_lowercase();
        match ext.as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "svg" | "heic" | "avif" | "tif"
            | "tiff" => Self::Image,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "ts" => Self::Video,
            "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" => Self::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" => Self::Archive,
            "txt" | "md" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv"
            | "rtf" | "odt" | "epub" | "json" | "xml" | "html" | "htm" => Self::Document,
            "apk" => Self::Apk,
            _ => Self::Other,
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Archive => "archive",
            Self::Document => "document",
            Self::Apk => "apk",
            Self::Other => "other",
        }
    }

    fn from_code(code: &str) -> Self {
        match code {
            "image" => Self::Image,
            "video" => Self::Video,
            "audio" => Self::Audio,
            "archive" => Self::Archive,
            "document" => Self::Document,
            "apk" => Self::Apk,
            _ => Self::Other,
        }
    }
}

impl fmt::Display for MediaCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub category: MediaCategory,
    pub size: u64,
    pub modified: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryStat {
    pub category: MediaCategory,
    pub count: usize,
    pub bytes: u64,
}

pub struct MediaLibrary;

impl MediaLibrary {
    /// 在已有 SQLite 连接上建立媒体库索引表，避免多开数据库文件。
    /// 惰性建表：仅在首次真正读写媒体库时执行，避免空载启动占用。
    pub fn ensure(conn: &Mutex<Connection>) {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            let _ = Self::attach(conn);
        });
    }

    pub fn attach(conn: &Mutex<Connection>) -> rusqlite::Result<()> {
        conn.lock().unwrap().execute_batch(
            "CREATE TABLE IF NOT EXISTS media_items (
                id TEXT PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                category TEXT NOT NULL,
                size INTEGER NOT NULL,
                modified INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_media_category ON media_items(category, modified DESC);",
        )
    }

    pub fn upsert(conn: &Mutex<Connection>, path: &Path) -> rusqlite::Result<Option<MediaItem>> {
        Self::ensure(conn);
        let meta = match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m,
            _ => return Ok(None),
        };
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || name.ends_with(".part") || name.starts_with('.') {
            return Ok(None);
        }
        let ext = path
            .extension()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let category = MediaCategory::from_ext(&ext);
        let path_str = path.to_string_lossy().to_string();
        let mut hasher = Sha256::new();
        hasher.update(path_str.as_bytes());
        let id = hex::encode(&hasher.finalize()[..16]);
        let size = meta.len();
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let item = MediaItem {
            id,
            path: path.to_path_buf(),
            name,
            category,
            size,
            modified,
        };
        conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO media_items (id, path, name, category, size, modified)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                item.id,
                path_str,
                item.name,
                item.category.code(),
                item.size as i64,
                item.modified
            ],
        )?;
        Ok(Some(item))
    }

    pub fn remove(conn: &Mutex<Connection>, path: &Path) -> rusqlite::Result<()> {
        Self::ensure(conn);
        conn.lock()
            .unwrap()
            .execute("DELETE FROM media_items WHERE path = ?1", params![path.to_string_lossy()])?;
        Ok(())
    }

    /// 扫描归档根目录；返回新增/更新的条目数量。
    pub fn scan_root(conn: &Mutex<Connection>, root: &Path) -> rusqlite::Result<usize> {
        Self::ensure(conn);
        let mut count = 0;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.is_dir() {
                    stack.push(path);
                } else if Self::upsert(conn, &path)?.is_some() {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    pub fn list(
        conn: &Mutex<Connection>,
        category: Option<MediaCategory>,
        query: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<MediaItem>> {
        Self::ensure(conn);
        let sql = "SELECT id, path, name, category, size, modified FROM media_items
                   WHERE (?1 = '' OR category = ?1) AND (?2 = '' OR lower(name) LIKE '%' || lower(?2) || '%')
                   ORDER BY modified DESC LIMIT ?3";
        let cat_filter = category.map(|c| c.code().to_string()).unwrap_or_default();
        let conn = conn.lock().unwrap();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![cat_filter, query, limit as i64], |row| {
            let path_str: String = row.get(1)?;
            let code: String = row.get(3)?;
            Ok(MediaItem {
                id: row.get(0)?,
                path: PathBuf::from(path_str),
                name: row.get(2)?,
                category: MediaCategory::from_code(&code),
                size: row.get::<_, i64>(4)? as u64,
                modified: row.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn stats(conn: &Mutex<Connection>) -> rusqlite::Result<Vec<CategoryStat>> {
        Self::ensure(conn);
        let conn = conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT category, COUNT(*), COALESCE(SUM(size), 0) FROM media_items GROUP BY category",
        )?;
        let rows = stmt.query_map([], |row| {
            let code: String = row.get(0)?;
            Ok(CategoryStat {
                category: MediaCategory::from_code(&code),
                count: row.get(1)?,
                bytes: row.get::<_, i64>(2)? as u64,
            })
        })?;
        rows.collect()
    }

    /// 使用系统默认程序打开图片/视频/音频/文档或安装 APK。
    pub fn open_with_system(path: &Path) -> Result<(), String> {
        if !path.is_file() {
            return Err(format!("文件不存在: {}", path.display()));
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let mut cmd = std::process::Command::new("cmd");
            // CREATE_NO_WINDOW，避免弹黑框
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
            cmd.args(["/C", "start", "", &path.to_string_lossy()]);
            cmd.spawn()
                .map_err(|e| format!("启动系统打开失败: {e}"))?;
            Ok(())
        }
        #[cfg(target_os = "linux")]
        {
            std::process::Command::new("xdg-open")
                .arg(path)
                .spawn()
                .map_err(|e| format!("启动 xdg-open 失败: {e}"))?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(path)
                .spawn()
                .map_err(|e| format!("启动 open 失败: {e}"))?;
            Ok(())
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            Err("当前平台不支持系统调用打开".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_and_index() {
        assert_eq!(MediaCategory::from_ext("JPG"), MediaCategory::Image);
        assert_eq!(MediaCategory::from_ext("mkv"), MediaCategory::Video);
        assert_eq!(MediaCategory::from_ext("opus"), MediaCategory::Audio);
        assert_eq!(MediaCategory::from_ext("7z"), MediaCategory::Archive);
        assert_eq!(MediaCategory::from_ext("docx"), MediaCategory::Document);
        assert_eq!(MediaCategory::from_ext("apk"), MediaCategory::Apk);
        assert_eq!(MediaCategory::from_ext("bin"), MediaCategory::Other);

        let dir = std::env::temp_dir().join(format!("lanzone-medialib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.png");
        std::fs::write(&file, b"png-bytes").unwrap();
        let conn = Mutex::new(Connection::open_in_memory().unwrap());
        MediaLibrary::attach(&conn).unwrap();
        assert_eq!(MediaLibrary::scan_root(&conn, &dir).unwrap(), 1);
        let items = MediaLibrary::list(&conn, Some(MediaCategory::Image), "sample", 10).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "sample.png");
        assert_eq!(items[0].size, 9);
        let stats = MediaLibrary::stats(&conn).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].bytes, 9);
        std::fs::remove_dir_all(&dir).ok();
    }
}
