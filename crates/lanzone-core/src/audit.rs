//! 按天审计日志、带宽统计与诊断报告。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub id: String,
    pub ts: i64,
    pub kind: String,
    pub peer_id: String,
    pub detail: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BandwidthDay {
    pub day: String,
    pub direction: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticInfo {
    pub version: String,
    pub node_id: String,
    pub zone_name: String,
    pub discovery_port: u16,
    pub transport_port: u16,
    pub mode: String,
    pub peers: usize,
    pub links: usize,
    pub policy: String,
    pub save_root: String,
    pub rate_limit_bps: Option<u64>,
    pub media_recording: bool,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub info: DiagnosticInfo,
    pub today_rx_bytes: u64,
    pub today_tx_bytes: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub recent_events: Vec<AuditRecord>,
}

pub struct AuditStore;

impl AuditStore {
    /// 惰性建表：仅在首次写入/查询审计时执行。
    pub fn ensure(conn: &Mutex<Connection>) {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            let _ = Self::attach(conn);
        });
    }

    pub fn attach(conn: &Mutex<Connection>) -> rusqlite::Result<()> {
        conn.lock().unwrap().execute_batch(
            "CREATE TABLE IF NOT EXISTS audit_logs (
                id TEXT PRIMARY KEY,
                ts INTEGER NOT NULL,
                kind TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                detail TEXT NOT NULL,
                bytes INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_logs(ts DESC);
            CREATE TABLE IF NOT EXISTS bandwidth_daily (
                day TEXT NOT NULL,
                direction TEXT NOT NULL,
                bytes INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (day, direction)
            );",
        )
    }

    pub fn append(conn: &Mutex<Connection>, record: &AuditRecord) -> rusqlite::Result<()> {
        Self::ensure(conn);
        conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO audit_logs (id, ts, kind, peer_id, detail, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                record.id,
                record.ts,
                record.kind,
                record.peer_id,
                record.detail,
                record.bytes as i64
            ],
        )?;
        Ok(())
    }

    pub fn recent(conn: &Mutex<Connection>, limit: usize) -> rusqlite::Result<Vec<AuditRecord>> {
        Self::ensure(conn);
        let conn = conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, ts, kind, peer_id, detail, bytes FROM audit_logs ORDER BY ts DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(AuditRecord {
                id: row.get(0)?,
                ts: row.get(1)?,
                kind: row.get(2)?,
                peer_id: row.get(3)?,
                detail: row.get(4)?,
                bytes: row.get::<_, i64>(5)? as u64,
            })
        })?;
        rows.collect()
    }

    pub fn add_bandwidth(
        conn: &Mutex<Connection>,
        day: &str,
        direction: &str,
        bytes: u64,
    ) -> rusqlite::Result<()> {
        Self::ensure(conn);
        conn.lock().unwrap().execute(
            "INSERT INTO bandwidth_daily (day, direction, bytes) VALUES (?1, ?2, ?3)
             ON CONFLICT(day, direction) DO UPDATE SET bytes = bytes + excluded.bytes",
            params![day, direction, bytes as i64],
        )?;
        Ok(())
    }

    pub fn bandwidth_by_day(
        conn: &Mutex<Connection>,
        limit: usize,
    ) -> rusqlite::Result<Vec<BandwidthDay>> {
        Self::ensure(conn);
        let conn = conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT day, direction, bytes FROM bandwidth_daily ORDER BY day DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(BandwidthDay {
                day: row.get(0)?,
                direction: row.get(1)?,
                bytes: row.get::<_, i64>(2)? as u64,
            })
        })?;
        rows.collect()
    }

    pub fn diagnostics(
        conn: &Mutex<Connection>,
        info: DiagnosticInfo,
    ) -> rusqlite::Result<DiagnosticReport> {
        Self::ensure(conn);
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut total_rx = 0u64;
        let mut total_tx = 0u64;
        let mut today_rx = 0u64;
        let mut today_tx = 0u64;
        {
            let db = conn.lock().unwrap();
            let mut stmt = db.prepare("SELECT day, direction, bytes FROM bandwidth_daily")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)? as u64))
            })?;
            for row in rows.flatten() {
                let (day, dir, bytes) = row;
                let is_today = day == today;
                match dir.as_str() {
                    "in" => {
                        total_rx += bytes;
                        if is_today {
                            today_rx += bytes;
                        }
                    }
                    "out" => {
                        total_tx += bytes;
                        if is_today {
                            today_tx += bytes;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(DiagnosticReport {
            info,
            today_rx_bytes: today_rx,
            today_tx_bytes: today_tx,
            total_rx_bytes: total_rx,
            total_tx_bytes: total_tx,
            recent_events: Self::recent(conn, 20)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_and_bandwidth() {
        let conn = Mutex::new(Connection::open_in_memory().unwrap());
        AuditStore::attach(&conn).unwrap();
        AuditStore::append(
            &conn,
            &AuditRecord {
                id: "e1".into(),
                ts: 1,
                kind: "transfer_completed".into(),
                peer_id: "bob".into(),
                detail: "a.txt".into(),
                bytes: 1024,
            },
        )
        .unwrap();
        AuditStore::add_bandwidth(&conn, "2026-12-22", "in", 1024).unwrap();
        AuditStore::add_bandwidth(&conn, "2026-12-22", "in", 512).unwrap();
        let records = AuditStore::recent(&conn, 10).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].bytes, 1024);
        let bw = AuditStore::bandwidth_by_day(&conn, 10).unwrap();
        assert_eq!(bw[0].bytes, 1536);
    }
}
