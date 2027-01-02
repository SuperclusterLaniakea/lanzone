//! 本地消息历史（加密 SQLite）：消息正文（含图片/文件消息体）以 AES-256-GCM 密文落盘。

use crate::secret::{self, DEFAULT_DB_PASSWORD};
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct HistoryRecord {
    pub id: String,
    pub peer_id: String,
    pub direction: String,
    pub body: String,
    pub ts: i64,
}

pub struct HistoryStore {
    conn: Arc<Mutex<Connection>>,
    password: std::sync::Mutex<String>,
}

impl HistoryStore {
    pub fn open(path: &Path, password: &str) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path)?;
        // 空载常驻内存优化：SQLite 默认页缓存 2MB，降至 512KB，避免 WAL 共享内存映射。
        conn.execute_batch(
            "PRAGMA cache_size = -512;
             PRAGMA temp_store = MEMORY;
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                direction TEXT NOT NULL,
                body TEXT NOT NULL,
                ts INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_peer_ts ON messages(peer_id, ts);",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            password: std::sync::Mutex::new(if password.is_empty() {
                DEFAULT_DB_PASSWORD.to_string()
            } else {
                password.to_string()
            }),
        })
    }

    pub fn password(&self) -> String {
        self.password.lock().unwrap().clone()
    }

    pub fn append(&self, record: &HistoryRecord) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        let body = secret::encrypt_text(&self.password.lock().unwrap(), &record.body);
        conn.execute(
            "INSERT OR REPLACE INTO messages (id, peer_id, direction, body, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![record.id, record.peer_id, record.direction, body, record.ts],
        )?;
        Ok(())
    }

    pub fn conn(&self) -> &Arc<Mutex<Connection>> {
        &self.conn
    }

    pub fn recent(&self, peer_id: &str, limit: usize) -> rusqlite::Result<Vec<HistoryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, peer_id, direction, body, ts FROM messages WHERE peer_id = ?1 ORDER BY ts DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![peer_id, limit as i64], |row| {
            let raw_body: String = row.get(3)?;
            let body = secret::decrypt_text(&self.password.lock().unwrap(), &raw_body).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
                )
            })?;
            Ok(HistoryRecord {
                id: row.get(0)?,
                peer_id: row.get(1)?,
                direction: row.get(2)?,
                body,
                ts: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// 迁移口令：用当前口令解密全部消息体，再以新口令重加密写回（事务内完成）。
    /// 用于「首次启动强制修改默认口令」：旧密文全部转换，避免改口令后历史不可读。
    pub fn rekey(&self, new_password: &str) -> rusqlite::Result<usize> {
        let old_password = self.password.lock().unwrap().clone();
        let conn = self.conn.lock().unwrap();
        let rows: Vec<(String, String)> = {
            let mut stmt = conn.prepare("SELECT id, body FROM messages")?;
            let iter = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
            iter.collect::<rusqlite::Result<_>>()?
        };
        let mut migrated = 0usize;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> rusqlite::Result<usize> {
            let mut stmt = conn.prepare("UPDATE messages SET body = ?1 WHERE id = ?2")?;
            for (id, body) in &rows {
                let plain = match secret::decrypt_text(&old_password, body) {
                    Ok(p) => p,
                    // 历史明文（老版本未加密）或已损坏：原样保留
                    Err(_) => body.clone(),
                };
                stmt.execute([secret::encrypt_text(new_password, &plain), id.clone()])?;
                migrated += 1;
            }
            Ok(migrated)
        })();
        match result {
            Ok(n) => {
                conn.execute_batch("COMMIT")?;
                *self.password.lock().unwrap() = new_password.to_string();
                Ok(n)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_persists_encrypted_body() {
        let dir = std::env::temp_dir().join(format!(
            "lanzone-history-test-{}",
            lanzone_crypto::random_bytes::<4>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
        let path = dir.join("history.sqlite");
        let store = HistoryStore::open(&path, DEFAULT_DB_PASSWORD).unwrap();
        let record = HistoryRecord {
            id: "m1".into(),
            peer_id: "peer-A".into(),
            direction: "in".into(),
            body: r#"{"Text":{"text":"私密聊天内容"}}"#.into(),
            ts: 1_700_000_000,
        };
        store.append(&record).unwrap();
        // 直接读 SQLite 原文不得包含明文
        let raw = std::fs::read(&path).unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert!(!raw.contains("私密聊天内容"));
        assert_eq!(store.recent("peer-A", 10).unwrap()[0].body, record.body);
        // 错误口令无法读取
        let wrong = HistoryStore::open(&path, "wrong").unwrap();
        assert!(wrong.recent("peer-A", 10).is_err());
        drop(wrong);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rekey_migrates_all_records_to_new_password() {
        let dir = std::env::temp_dir().join(format!(
            "lanzone-rekey-test-{}",
            lanzone_crypto::random_bytes::<4>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
        let path = dir.join("history.sqlite");
        let store = HistoryStore::open(&path, DEFAULT_DB_PASSWORD).unwrap();
        for i in 0..3 {
            store
                .append(&HistoryRecord {
                    id: format!("m{i}"),
                    peer_id: "peer-A".into(),
                    direction: "in".into(),
                    body: format!(r#"{{"Text":{{"text":"msg-{i}"}}}}"#),
                    ts: 1_700_000_000 + i,
                })
                .unwrap();
        }
        // 改口令迁移
        let migrated = store.rekey("new-pass-2027").unwrap();
        assert_eq!(migrated, 3);
        // 新口令可读且内容一致
        let rows = store.recent("peer-A", 10).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|r| r.body.contains("msg-1")));
        // 旧口令已无法读取
        drop(rows);
        let old = HistoryStore::open(&path, DEFAULT_DB_PASSWORD).unwrap();
        assert!(old.recent("peer-A", 10).is_err());
        drop(old);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
