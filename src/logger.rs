//! 日志：内存环形缓冲（2000 条）+ 文件轮转（5MB × 3 备份，自实现）。
//! UI 通过版本号判断是否需要重新 tail，避免每帧加锁拷贝。

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_BUF: usize = 2000;
const MAX_FILE: u64 = 5 * 1024 * 1024;
const BACKUPS: u32 = 3;

struct Inner {
    buf: VecDeque<String>,
    file: Option<File>,
    size: u64,
    path: PathBuf,
    max_file: u64,
}

pub struct Logger {
    inner: Mutex<Inner>,
    version: AtomicU64,
}

impl Logger {
    pub fn new(path: PathBuf) -> Arc<Logger> {
        Self::with_max_file(path, MAX_FILE)
    }

    pub fn with_max_file(path: PathBuf, max_file: u64) -> Arc<Logger> {
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let size = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        Arc::new(Logger {
            inner: Mutex::new(Inner {
                buf: VecDeque::with_capacity(256),
                file,
                size,
                path,
                max_file,
            }),
            version: AtomicU64::new(0),
        })
    }

    /// 长期运行防投毒：锁中毒时取回内部数据继续用。
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn info(&self, msg: &str) {
        self.write("INFO", " ", msg);
    }

    pub fn warn(&self, msg: &str) {
        self.write("WARN", "!", msg);
    }

    pub fn error(&self, msg: &str) {
        self.write("ERROR", "X", msg);
    }

    pub fn success(&self, msg: &str) {
        self.write("INFO", "OK", msg);
    }

    fn write(&self, level: &str, mark: &str, msg: &str) {
        let now = chrono::Local::now();
        let mem_line = format!("[{}] {} {}", now.format("%H:%M:%S"), mark, msg);
        let file_line = format!("{} [{}] {}\n", now.format("%Y-%m-%d %H:%M:%S"), level, msg);
        {
            let mut inner = self.lock();
            inner.buf.push_back(mem_line);
            if inner.buf.len() > MAX_BUF {
                inner.buf.pop_front();
            }
            if inner.file.is_some() {
                if inner.size + file_line.len() as u64 > inner.max_file {
                    rotate(&mut inner);
                }
                if let Some(f) = inner.file.as_mut() {
                    match f.write_all(file_line.as_bytes()) {
                        Ok(()) => inner.size += file_line.len() as u64,
                        // 写失败静默降级：只保留内存日志
                        Err(_) => inner.file = None,
                    }
                }
            }
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn tail(&self, n: usize) -> Vec<String> {
        let inner = self.lock();
        let skip = inner.buf.len().saturating_sub(n);
        inner.buf.iter().skip(skip).cloned().collect()
    }
}

/// 链式轮转：删 .3，.2→.3，.1→.2，当前→.1，重开新文件。
fn rotate(inner: &mut Inner) {
    inner.file = None; // 先关闭句柄（Windows 上 rename 需要）
    let bak = |i: u32| PathBuf::from(format!("{}.{}", inner.path.display(), i));
    let _ = fs::remove_file(bak(BACKUPS));
    for i in (1..BACKUPS).rev() {
        let _ = fs::rename(bak(i), bak(i + 1));
    }
    let _ = fs::rename(&inner.path, bak(1));
    inner.file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inner.path)
        .ok();
    inner.size = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stm-log-{}-{}", tag, uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("tunnel-rs.log")
    }

    #[test]
    fn buffer_capped_and_tail() {
        let path = tmp_path("buf");
        let log = Logger::new(path.clone());
        for i in 0..2500 {
            log.info(&format!("line {i}"));
        }
        let tail = log.tail(200);
        assert_eq!(tail.len(), 200);
        assert!(tail.last().unwrap().contains("line 2499"));
        assert!(tail.first().unwrap().contains("line 2300"));
        assert_eq!(log.version(), 2500);
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn rotation_chain() {
        let path = tmp_path("rot");
        // 小阈值快速触发轮转
        let log = Logger::with_max_file(path.clone(), 200);
        for i in 0..100 {
            log.info(&format!("rotating line number {i} padded padded padded"));
        }
        let dir = path.parent().unwrap();
        assert!(path.exists());
        assert!(dir.join("tunnel-rs.log.1").exists());
        assert!(dir.join("tunnel-rs.log.2").exists());
        assert!(dir.join("tunnel-rs.log.3").exists());
        assert!(!dir.join("tunnel-rs.log.4").exists());
        // 当前文件不超过阈值太多
        let size = fs::metadata(&path).unwrap().len();
        assert!(size <= 400, "size={size}");
        fs::remove_dir_all(dir).ok();
    }
}
