//! redb-backed session mapping for the IM bridge.
//!
//! 每个 `(platform, chat_id)` 对应一条 NeoMind chat session，首次入站时建，
//! 后续复用；`/reset` 或管理命令可清掉重建。

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

const IM_SESSIONS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("im_sessions");
const IM_INVITES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("im_invites");
const IM_ALLOWLIST_TABLE: TableDefinition<&str, &str> = TableDefinition::new("im_allowlist");
const IM_META_TABLE: TableDefinition<&str, &str> = TableDefinition::new("im_meta");
/// 持久化的 IM bridge 凭证。key = platform as_str（`"telegram"` / `"feishu"`，
/// 每平台最多一条），value = JSON `{bot_token?, api_base?, app_id?, app_secret?, domain?}`
/// （只存凭证字段，platform 已在 key 里）。重启后 `reload_persisted_bridges`
/// 读此表重建 registry。
const IM_BRIDGES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("im_bridges");

/// 唯一定位一条 IM↔NeoMind session 映射。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionKey {
    pub platform: String,
    pub chat_id: String,
}

impl SessionKey {
    /// redb 单表 key：`<platform>:<chat_id>`。
    pub fn composite(&self) -> String {
        format!("{}:{}", self.platform, self.chat_id)
    }
}

/// 一条映射记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImSessionRecord {
    pub neo_session_id: String,
    pub bound_agent_id: String,
    pub alias: Option<String>,
    pub created_at: i64,
    pub last_active: i64,
}

/// Default TTL for unused invite tokens (24 hours).
pub const DEFAULT_INVITE_TTL_SECS: i64 = 86_400;

/// 一次性邀请 token 的记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteRecord {
    pub created_at: i64,
    pub used: bool,
    pub bound_chat_id: Option<String>,
    pub bound_at: Option<i64>,
    #[serde(default)]
    pub platform: Option<String>,
}

/// IM session 存储（redb），并发安全（`Arc<Database>` 内部可跨线程共享）。
pub struct ImSessionStore {
    db: Arc<Database>,
}

impl ImSessionStore {
    /// 在 `data_dir` 下创建/打开 `im_sessions.redb`，并确保表存在。
    pub fn open<P: AsRef<Path>>(data_dir: P) -> Result<Self, anyhow::Error> {
        let path = data_dir.as_ref().join("im_sessions.redb");
        let db = Database::create(&path)?;
        // 确保表存在（沿用 MessageStore::open / ChannelRegistry::with_storage 的模式）。
        let tx = db.begin_write()?;
        {
            tx.open_table(IM_SESSIONS_TABLE)?;
            tx.open_table(IM_INVITES_TABLE)?;
            tx.open_table(IM_ALLOWLIST_TABLE)?;
            tx.open_table(IM_BRIDGES_TABLE)?;
            tx.open_table(IM_META_TABLE)?;
        }
        tx.commit()?;
        Ok(Self { db: Arc::new(db) })
    }

    /// 读取一条记录，不存在返回 `None`。
    pub fn get(&self, key: &SessionKey) -> Result<Option<ImSessionRecord>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_SESSIONS_TABLE)?;
        Ok(match t.get(key.composite().as_str())? {
            Some(v) => Some(serde_json::from_str(v.value())?),
            None => None,
        })
    }

    /// 不存在则用给定 `(session_id, agent_id)` 建；存在则返回现有（**不覆盖**）。返回当前记录。
    ///
    /// 读+写在同一个写事务内完成，避免并发初始化或 `/reset` 竞态。
    pub fn get_or_create(
        &self,
        key: &SessionKey,
        session_id: &str,
        agent_id: &str,
    ) -> Result<ImSessionRecord, anyhow::Error> {
        let composite = key.composite();
        let tx = self.db.begin_write()?;
        let (rec, inserted) = {
            let mut t = tx.open_table(IM_SESSIONS_TABLE)?;
            let existing: Option<ImSessionRecord> = match t.get(composite.as_str())? {
                Some(v) => Some(serde_json::from_str(v.value())?),
                None => None,
            };
            match existing {
                Some(r) => (r, false),
                None => {
                    let now = now_secs();
                    let rec = ImSessionRecord {
                        neo_session_id: session_id.into(),
                        bound_agent_id: agent_id.into(),
                        alias: None,
                        created_at: now,
                        last_active: now,
                    };
                    let json = serde_json::to_string(&rec)?;
                    t.insert(composite.as_str(), json.as_str())?;
                    (rec, true)
                }
            }
        };
        if inserted {
            tx.commit()?;
        } else {
            tx.abort()?;
        }
        Ok(rec)
    }

    /// 更新 `last_active`；不存在则空操作。
    ///
    /// 在单个写事务内读-改-写，防止 `/reset` 删除记录后被并发 `touch` 复活。
    pub fn touch(&self, key: &SessionKey) -> Result<(), anyhow::Error> {
        let composite = key.composite();
        let tx = self.db.begin_write()?;
        let updated = {
            let mut t = tx.open_table(IM_SESSIONS_TABLE)?;
            let existing: Option<ImSessionRecord> = match t.get(composite.as_str())? {
                Some(v) => Some(serde_json::from_str(v.value())?),
                None => None,
            };
            if let Some(mut r) = existing {
                r.last_active = now_secs();
                let json = serde_json::to_string(&r)?;
                t.insert(composite.as_str(), json.as_str())?;
                true
            } else {
                false
            }
        };
        if updated {
            tx.commit()?;
        } else {
            tx.abort()?;
        }
        Ok(())
    }

    /// 删除记录（`/reset` 等命令）；不存在算成功。
    pub fn reset(&self, key: &SessionKey) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_SESSIONS_TABLE)?;
            t.remove(key.composite().as_str())?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    fn put(&self, key: &SessionKey, rec: &ImSessionRecord) -> Result<(), anyhow::Error> {
        let json = serde_json::to_string(rec)?;
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_SESSIONS_TABLE)?;
            t.insert(key.composite().as_str(), json.as_str())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 删除 `last_active` 早于 `cutoff` 的记录，返回删除数。
    ///
    /// 用于后台周期性清理（见 `start_im_router` 的 cleanup task）：
    /// 长期不活跃的 IM↔NeoMind 映射会被回收，下次该 chat 入站时自动重建。
    /// 空表或全新鲜记录返回 0。先收集 key 再删，避免在 iter 借用期 mutate 同表。
    pub fn evict_expired(&self, cutoff: i64) -> Result<usize, anyhow::Error> {
        let tx = self.db.begin_write()?;
        let mut removed = 0;
        {
            let mut t = tx.open_table(IM_SESSIONS_TABLE)?;
            // 先收集待删除 key（String 拷贝出借用域），避免一边 iter 一边 remove。
            let stale_keys: Vec<String> = {
                let mut out = Vec::new();
                for item in t.iter()? {
                    let (k, v) = item?;
                    let rec: ImSessionRecord = serde_json::from_str(v.value())?;
                    if rec.last_active < cutoff {
                        out.push(k.value().to_string());
                    }
                }
                out
            };
            for k in stale_keys {
                t.remove(k.as_str())?;
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// 生成一条未使用的 invite token（32 随机字节 → base64url，无 padding）。
    pub fn create_invite(&self) -> Result<String, anyhow::Error> {
        self.create_invite_inner(None)
    }

    /// 生成一条限定平台（如 `"telegram"` / `"feishu"`）的未使用 invite token。
    pub fn create_invite_for(&self, platform: &str) -> Result<String, anyhow::Error> {
        self.create_invite_inner(Some(platform.to_string()))
    }

    fn create_invite_inner(&self, platform: Option<String>) -> Result<String, anyhow::Error> {
        let token = random_token();
        let rec = InviteRecord {
            created_at: now_secs(),
            used: false,
            bound_chat_id: None,
            bound_at: None,
            platform,
        };
        let json = serde_json::to_string(&rec)?;
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_INVITES_TABLE)?;
            t.insert(token.as_str(), json.as_str())?;
        }
        tx.commit()?;
        Ok(token)
    }

    /// 原子消费：未使用且未过期（默认 24h TTL） → 标记 used + 绑定 chat_id，返回 true；
    /// 已用/缺失/已过期 → 返回 false（过期记录会被立即清理）。
    ///
    /// get + conditional-set 必须在同一个写事务内，否则两个并发的 `/start`
    /// 绑定可能都看到「未使用」并双绑。
    pub fn consume_invite(&self, token: &str, chat_id: &str) -> Result<bool, anyhow::Error> {
        self.consume_invite_inner(None, token, chat_id, DEFAULT_INVITE_TTL_SECS)
    }

    /// 原子消费（限定平台：若 invite 记录了平台，则必须匹配；兼容 `platform: None` 的历史记录）。
    pub fn consume_invite_for(
        &self,
        platform: &str,
        token: &str,
        chat_id: &str,
    ) -> Result<bool, anyhow::Error> {
        self.consume_invite_inner(Some(platform), token, chat_id, DEFAULT_INVITE_TTL_SECS)
    }

    /// 原子消费（支持自定义 TTL，秒）。
    pub fn consume_invite_with_ttl(
        &self,
        token: &str,
        chat_id: &str,
        ttl_secs: i64,
    ) -> Result<bool, anyhow::Error> {
        self.consume_invite_inner(None, token, chat_id, ttl_secs)
    }

    fn consume_invite_inner(
        &self,
        expected_platform: Option<&str>,
        token: &str,
        chat_id: &str,
        ttl_secs: i64,
    ) -> Result<bool, anyhow::Error> {
        let tx = self.db.begin_write()?;
        let now = now_secs();
        let consumed = {
            let mut t = tx.open_table(IM_INVITES_TABLE)?;
            // 先把 guard 里的数据拷出（释放不可变借用），再决定是否写入。
            // 读+写仍在同一个写事务内，redb 的写锁保证两个并发 bind 不会都成功。
            let existing: Option<InviteRecord> = match t.get(token)? {
                Some(v) => Some(serde_json::from_str(v.value())?),
                None => None,
            };
            match existing {
                Some(rec) if !rec.used && now.saturating_sub(rec.created_at) > ttl_secs => {
                    t.remove(token)?;
                    false
                }
                Some(mut rec) if !rec.used => {
                    if let (Some(req_p), Some(rec_p)) = (expected_platform, rec.platform.as_deref())
                    {
                        if rec_p != req_p {
                            false
                        } else {
                            rec.used = true;
                            rec.bound_chat_id = Some(chat_id.to_string());
                            rec.bound_at = Some(now);
                            let json = serde_json::to_string(&rec)?;
                            t.insert(token, json.as_str())?;
                            true
                        }
                    } else {
                        rec.used = true;
                        rec.bound_chat_id = Some(chat_id.to_string());
                        rec.bound_at = Some(now);
                        let json = serde_json::to_string(&rec)?;
                        t.insert(token, json.as_str())?;
                        true
                    }
                }
                _ => false,
            }
        };
        tx.commit()?;
        Ok(consumed)
    }

    /// 清理所有已过期（`now - created_at > ttl_secs`）的未使用 invite，返回删除数量。
    pub fn prune_expired_invites(&self, ttl_secs: i64) -> Result<usize, anyhow::Error> {
        let tx = self.db.begin_write()?;
        let now = now_secs();
        let mut removed = 0;
        {
            let mut t = tx.open_table(IM_INVITES_TABLE)?;
            let expired_tokens: Vec<String> = {
                let mut out = Vec::new();
                for item in t.iter()? {
                    let (k, v) = item?;
                    let rec: InviteRecord = serde_json::from_str(v.value())?;
                    if !rec.used && now.saturating_sub(rec.created_at) > ttl_secs {
                        out.push(k.value().to_string());
                    }
                }
                out
            };
            for tok in expired_tokens {
                t.remove(tok.as_str())?;
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// 列出全部 invite（`(token, record)`），无顺序保证。
    pub fn list_invites(&self) -> Result<Vec<(String, InviteRecord)>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_INVITES_TABLE)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (k, v) = item?;
            let rec: InviteRecord = serde_json::from_str(v.value())?;
            out.push((k.value().to_string(), rec));
        }
        Ok(out)
    }

    /// 列出指定平台的 invite（包含历史未标注平台 `platform: None` 的兼容记录）。
    pub fn list_invites_for(
        &self,
        platform: &str,
    ) -> Result<Vec<(String, InviteRecord)>, anyhow::Error> {
        let all = self.list_invites()?;
        Ok(all
            .into_iter()
            .filter(|(_, rec)| {
                rec.platform
                    .as_deref()
                    .map(|p| p == platform)
                    .unwrap_or(true)
            })
            .collect())
    }

    /// 撤销 invite；不存在算成功（幂等）。
    pub fn revoke_invite(&self, token: &str) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_INVITES_TABLE)?;
            t.remove(token)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 把 chat_id 加入白名单（允许新会话通过 invite 自动绑定后入站）。
    /// 重复 add 幂等（同 key 覆盖时间戳，不产生重复项）。
    pub fn allow_add(&self, chat_id: &str) -> Result<(), anyhow::Error> {
        let now = now_secs().to_string();
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_ALLOWLIST_TABLE)?;
            t.insert(chat_id, now.as_str())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 从白名单移除；不存在算成功（幂等）。
    pub fn allow_remove(&self, chat_id: &str) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_ALLOWLIST_TABLE)?;
            t.remove(chat_id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 列出全部白名单原始 key（无顺序保证）。
    pub fn allow_list(&self) -> Result<Vec<String>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_ALLOWLIST_TABLE)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (k, _v) = item?;
            out.push(k.value().to_string());
        }
        Ok(out)
    }

    /// 将 `(platform, chat_id)` 以 `"{platform}:{chat_id}"` 形式加入白名单。
    pub fn allow_add_for(&self, platform: &str, chat_id: &str) -> Result<(), anyhow::Error> {
        let scoped = format!("{platform}:{chat_id}");
        self.allow_add(&scoped)
    }

    /// 从白名单移除指定 `(platform, chat_id)`；同时兼容清理历史裸 key `chat_id`。
    pub fn allow_remove_for(&self, platform: &str, chat_id: &str) -> Result<(), anyhow::Error> {
        let scoped = format!("{platform}:{chat_id}");
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_ALLOWLIST_TABLE)?;
            t.remove(scoped.as_str())?;
            t.remove(chat_id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 列出解析后的全部白名单条目 `(Option<platform>, chat_id)`。
    /// 不含 `:` 的历史裸 key 解析为 `(None, key)`。
    pub fn allow_list_entries(&self) -> Result<Vec<(Option<String>, String)>, anyhow::Error> {
        let raw = self.allow_list()?;
        Ok(raw
            .into_iter()
            .map(|k| match k.split_once(':') {
                Some((p, c)) => (Some(p.to_string()), c.to_string()),
                None => (None, k),
            })
            .collect())
    }

    /// 列出指定平台的白名单 `chat_id`（包含历史未分平台 `None` 条目，并去重）。
    pub fn allow_list_for(&self, platform: &str) -> Result<Vec<String>, anyhow::Error> {
        let entries = self.allow_list_entries()?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (p, chat_id) in entries {
            let matches = match p.as_deref() {
                Some(entry_p) => entry_p == platform,
                None => true,
            };
            if matches && seen.insert(chat_id.clone()) {
                out.push(chat_id);
            }
        }
        Ok(out)
    }

    /// 列出全部 chat↔session 映射，返回 `(composite_key, record)`。
    ///
    /// composite_key 形如 `<platform>:<chat_id>`（见 `SessionKey::composite`）。
    /// 调用方按平台前缀过滤后，用 `splitn(2, ':').nth(1)` 还原 chat_id。
    /// 无顺序保证，与 `list_invites` 一致。
    pub fn list_sessions(&self) -> Result<Vec<(String, ImSessionRecord)>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_SESSIONS_TABLE)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (k, v) = item?;
            let rec: ImSessionRecord = serde_json::from_str(v.value())?;
            out.push((k.value().to_string(), rec));
        }
        Ok(out)
    }

    // ─────────── persisted bridge configs (reload on restart) ───────────

    /// 持久化一条 bridge 凭证（upsert）。`platform` 是 key（如 `"telegram"`），
    /// `config_json` 是凭证 JSON（见 `IM_BRIDGES_TABLE` 文档）。重启后由
    /// `reload_persisted_bridges` 读出重建 registry。
    pub fn persist_bridge(&self, platform: &str, config_json: &str) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_BRIDGES_TABLE)?;
            t.insert(platform, config_json)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 删除一条持久化 bridge 凭证；不存在算成功（幂等，与 `allow_remove` 一致）。
    pub fn delete_bridge(&self, platform: &str) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_BRIDGES_TABLE)?;
            t.remove(platform)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 列出全部持久化 bridge `(platform, config_json)`，无顺序保证（redb iter）。
    pub fn list_bridges(&self) -> Result<Vec<(String, String)>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_BRIDGES_TABLE)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (k, v) = item?;
            out.push((k.value().to_string(), v.value().to_string()));
        }
        Ok(out)
    }

    // ─────────── metadata (e.g. Telegram polling offset) ───────────

    /// 读取元数据表条目。
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, anyhow::Error> {
        let tx = self.db.begin_read()?;
        let t = tx.open_table(IM_META_TABLE)?;
        Ok(t.get(key)?.map(|v| v.value().to_string()))
    }

    /// 写入元数据表条目（upsert）。
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), anyhow::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut t = tx.open_table(IM_META_TABLE)?;
            t.insert(key, value)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 读取已持久化的 Telegram `getUpdates` offset。
    pub fn get_telegram_offset(&self) -> Result<Option<i64>, anyhow::Error> {
        Ok(self
            .get_meta("telegram_offset")?
            .and_then(|s| s.parse::<i64>().ok()))
    }

    /// 持久化已确认的 Telegram `getUpdates` offset。
    pub fn set_telegram_offset(&self, offset: i64) -> Result<(), anyhow::Error> {
        self.set_meta("telegram_offset", &offset.to_string())
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// 生成 32 随机字节的 URL-safe base64（无 padding），用作 invite token。
/// 用 `OsRng` 拿密码学级熵，避免可预测 token 被枚举绑定他人 chat。
fn random_token() -> String {
    use base64::Engine;
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn get_or_create_then_get() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        let key = SessionKey {
            platform: "telegram".into(),
            chat_id: "123".into(),
        };
        assert!(store.get(&key).unwrap().is_none());
        let r = store.get_or_create(&key, "sess-1", "agent-1").unwrap();
        assert_eq!(r.neo_session_id, "sess-1");
        let r2 = store.get(&key).unwrap().unwrap();
        assert_eq!(r2.neo_session_id, "sess-1"); // 复用，不新建
    }

    #[tokio::test]
    async fn list_sessions_returns_composite_key_and_record() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        // 空表 → 空 list。
        assert!(store.list_sessions().unwrap().is_empty());

        let key_a = SessionKey {
            platform: "telegram".into(),
            chat_id: "111".into(),
        };
        let key_b = SessionKey {
            platform: "telegram".into(),
            chat_id: "222".into(),
        };
        store.get_or_create(&key_a, "sess-a", "agent-1").unwrap();
        store.get_or_create(&key_b, "sess-b", "agent-1").unwrap();

        let mut rows = store.list_sessions().unwrap();
        assert_eq!(rows.len(), 2);
        // 排序后断言稳定。
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(rows[0].0, "telegram:111");
        assert_eq!(rows[0].1.neo_session_id, "sess-a");
        assert_eq!(rows[1].0, "telegram:222");
        assert_eq!(rows[1].1.neo_session_id, "sess-b");
        // composite key 形如 `<platform>:<chat_id>`，split_once 能还原 chat_id。
        assert_eq!(rows[0].0.split_once(':').map(|x| x.1), Some("111"));
    }

    #[test]
    fn evict_expired_removes_stale_records() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        let key = SessionKey {
            platform: "telegram".into(),
            chat_id: "123".into(),
        };
        // 插入一条 last_active = now - 8 天 的过期记录。
        let now = now_secs();
        let stale = ImSessionRecord {
            neo_session_id: "s1".into(),
            bound_agent_id: "a1".into(),
            alias: None,
            created_at: now - 8 * 86400,
            last_active: now - 8 * 86400,
        };
        store.put(&key, &stale).unwrap();
        // cutoff = now - 7 天：stale (8 天前) 应被删除。
        let removed = store.evict_expired(now - 7 * 86400).unwrap();
        assert_eq!(removed, 1);
        assert!(store.get(&key).unwrap().is_none());
    }

    #[test]
    fn evict_expired_keeps_fresh_records() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        let key = SessionKey {
            platform: "telegram".into(),
            chat_id: "456".into(),
        };
        // 一条新鲜记录（刚刚 active）+ 一条 10 天前的记录。
        let now = now_secs();
        let fresh = ImSessionRecord {
            neo_session_id: "fresh".into(),
            bound_agent_id: "a".into(),
            alias: None,
            created_at: now,
            last_active: now,
        };
        let old_key = SessionKey {
            platform: "telegram".into(),
            chat_id: "old".into(),
        };
        let old = ImSessionRecord {
            neo_session_id: "old".into(),
            bound_agent_id: "a".into(),
            alias: None,
            created_at: now - 10 * 86400,
            last_active: now - 10 * 86400,
        };
        store.put(&key, &fresh).unwrap();
        store.put(&old_key, &old).unwrap();
        let removed = store.evict_expired(now - 7 * 86400).unwrap();
        assert_eq!(removed, 1);
        // fresh 保留，old 删除。
        assert!(store.get(&key).unwrap().is_some());
        assert!(store.get(&old_key).unwrap().is_none());
    }

    #[test]
    fn evict_expired_empty_table_returns_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        let now = now_secs();
        let removed = store.evict_expired(now - 7 * 86400).unwrap();
        assert_eq!(removed, 0);
    }

    #[test]
    fn invite_create_consume_once_then_revoked() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();

        // create -> consume 成功返回 true，并绑定 chat_id。
        let token = store.create_invite().unwrap();
        let invites = store.list_invites().unwrap();
        assert_eq!(invites.len(), 1);
        let (_, rec) = &invites[0];
        assert!(!rec.used);
        assert!(rec.bound_chat_id.is_none());

        assert!(store.consume_invite(&token, "chat-1").unwrap());
        // 绑定后记录应反映 used=true + bound_chat_id。
        let rec = store
            .list_invites()
            .unwrap()
            .into_iter()
            .find(|(t, _)| t == &token)
            .map(|(_, r)| r)
            .unwrap();
        assert!(rec.used);
        assert_eq!(rec.bound_chat_id.as_deref(), Some("chat-1"));

        // 再次 consume 同 token 必须返回 false（已用，不能双绑）。
        assert!(!store.consume_invite(&token, "chat-2").unwrap());

        // revoke 后再 consume 仍返回 false（不存在）。
        store.revoke_invite(&token).unwrap();
        assert!(
            !store
                .list_invites()
                .unwrap()
                .into_iter()
                .any(|(t, _)| t == token.as_str())
        );
        assert!(!store.consume_invite(&token, "chat-3").unwrap());
    }

    #[test]
    fn consume_missing_invite_returns_false() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        // 不存在的 token consume 返回 false（不报错）。
        assert!(!store.consume_invite("nonexistent-token", "chat-x").unwrap());
    }

    #[test]
    fn revoke_missing_invite_is_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        // 删除不存在的 invite 视为成功（幂等）。
        store.revoke_invite("ghost").unwrap();
    }

    #[test]
    fn expired_invite_is_rejected_and_removed_on_consume_and_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();

        // Manually insert an expired unused invite (> 24h old).
        let old_rec = InviteRecord {
            created_at: now_secs() - DEFAULT_INVITE_TTL_SECS - 10,
            used: false,
            bound_chat_id: None,
            bound_at: None,
            platform: None,
        };
        let tx = store.db.begin_write().unwrap();
        {
            let mut t = tx.open_table(IM_INVITES_TABLE).unwrap();
            t.insert(
                "expired-1",
                serde_json::to_string(&old_rec).unwrap().as_str(),
            )
            .unwrap();
            t.insert(
                "expired-2",
                serde_json::to_string(&old_rec).unwrap().as_str(),
            )
            .unwrap();
        }
        tx.commit().unwrap();

        let fresh_tok = store.create_invite().unwrap();

        // Consuming an expired invite returns false and removes it.
        assert!(!store.consume_invite("expired-1", "chat-1").unwrap());
        assert!(
            !store
                .list_invites()
                .unwrap()
                .iter()
                .any(|(t, _)| t == "expired-1")
        );

        // Pruning removes remaining expired unused invites while keeping fresh ones.
        let pruned = store
            .prune_expired_invites(DEFAULT_INVITE_TTL_SECS)
            .unwrap();
        assert_eq!(pruned, 1);
        assert!(store.consume_invite(&fresh_tok, "chat-2").unwrap());
    }

    #[test]
    fn allowlist_add_remove_list_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();

        assert!(store.allow_list().unwrap().is_empty());

        store.allow_add("chat-a").unwrap();
        store.allow_add("chat-b").unwrap();

        let mut listed = store.allow_list().unwrap();
        listed.sort();
        assert_eq!(listed, vec!["chat-a".to_string(), "chat-b".to_string()]);

        // 重复 add 幂等（不报错；列表不应出现重复项）。
        store.allow_add("chat-a").unwrap();
        let mut listed2 = store.allow_list().unwrap();
        listed2.sort();
        assert_eq!(listed2, vec!["chat-a".to_string(), "chat-b".to_string()]);

        store.allow_remove("chat-a").unwrap();
        // remove 不存在的项也幂等。
        store.allow_remove("chat-ghost").unwrap();
        let mut listed3 = store.allow_list().unwrap();
        listed3.sort();
        assert_eq!(listed3, vec!["chat-b".to_string()]);
    }

    #[test]
    fn bridge_persist_list_delete_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();

        // 空表 → 空 list。
        assert!(store.list_bridges().unwrap().is_empty());

        // persist 两条不同 platform。
        store
            .persist_bridge("telegram", r#"{"bot_token":"tok1"}"#)
            .unwrap();
        store
            .persist_bridge("feishu", r#"{"app_id":"a","app_secret":"s"}"#)
            .unwrap();

        let mut listed = store.list_bridges().unwrap();
        listed.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, "feishu");
        assert_eq!(listed[1].0, "telegram");
        assert!(listed[1].1.contains("tok1"));

        // upsert：同 platform 再 persist 覆盖旧值（不产生重复 key）。
        store
            .persist_bridge("telegram", r#"{"bot_token":"tok2"}"#)
            .unwrap();
        let tele = store
            .list_bridges()
            .unwrap()
            .into_iter()
            .find(|(p, _)| p == "telegram")
            .expect("telegram present after upsert");
        assert!(tele.1.contains("tok2"));
        assert!(
            !tele.1.contains("tok1"),
            "upsert should overwrite, not append"
        );
        // 仍是 2 条（不是 3）。
        assert_eq!(store.list_bridges().unwrap().len(), 2);

        // delete 一条。
        store.delete_bridge("telegram").unwrap();
        assert!(
            store
                .list_bridges()
                .unwrap()
                .iter()
                .all(|(p, _)| p != "telegram")
        );
        assert_eq!(store.list_bridges().unwrap().len(), 1);

        // delete 不存在的 key 幂等（与 allow_remove 一致）。
        store.delete_bridge("ghost").unwrap();
        assert_eq!(store.list_bridges().unwrap().len(), 1);
    }

    #[test]
    fn touch_does_not_resurrect_reset_session() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        let key = SessionKey {
            platform: "telegram".into(),
            chat_id: "123".into(),
        };
        store.get_or_create(&key, "s1", "a1").unwrap();
        store.reset(&key).unwrap();
        store.touch(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
    }

    #[test]
    fn platform_scoped_allowlist_and_legacy_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        store.allow_add("legacy-chat").unwrap();
        store.allow_add_for("telegram", "tg-1").unwrap();
        store.allow_add_for("feishu", "fs-1").unwrap();

        let mut tg = store.allow_list_for("telegram").unwrap();
        tg.sort();
        assert_eq!(tg, vec!["legacy-chat".to_string(), "tg-1".to_string()]);

        let mut fs = store.allow_list_for("feishu").unwrap();
        fs.sort();
        assert_eq!(fs, vec!["fs-1".to_string(), "legacy-chat".to_string()]);

        let entries = store.allow_list_entries().unwrap();
        assert!(entries.contains(&(None, "legacy-chat".to_string())));
        assert!(entries.contains(&(Some("telegram".to_string()), "tg-1".to_string())));
        assert!(entries.contains(&(Some("feishu".to_string()), "fs-1".to_string())));

        // allow_remove_for removes both scoped and legacy bare key.
        store.allow_remove_for("telegram", "legacy-chat").unwrap();
        store.allow_remove_for("telegram", "tg-1").unwrap();
        assert!(store.allow_list_for("telegram").unwrap().is_empty());
        assert_eq!(
            store.allow_list_for("feishu").unwrap(),
            vec!["fs-1".to_string()]
        );
    }

    #[test]
    fn platform_scoped_invites_reject_mismatch_and_accept_legacy() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();

        let tg_tok = store.create_invite_for("telegram").unwrap();
        let legacy_tok = store.create_invite().unwrap();

        // Cross-platform consume must fail and leave the invite unconsumed.
        assert!(!store.consume_invite_for("feishu", &tg_tok, "fs-1").unwrap());
        assert!(
            store
                .consume_invite_for("telegram", &tg_tok, "tg-1")
                .unwrap()
        );

        // Legacy invite (platform: None) is accepted on any platform.
        assert!(
            store
                .consume_invite_for("feishu", &legacy_tok, "fs-2")
                .unwrap()
        );

        // list_invites_for filters out other platforms' invites while retaining legacy ones.
        let fs_tok = store.create_invite_for("feishu").unwrap();
        let tg_list = store.list_invites_for("telegram").unwrap();
        assert!(tg_list.iter().any(|(t, _)| t == &tg_tok));
        assert!(tg_list.iter().any(|(t, _)| t == &legacy_tok));
        assert!(!tg_list.iter().any(|(t, _)| t == &fs_tok));
    }

    #[test]
    fn telegram_offset_meta_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ImSessionStore::open(tmp.path()).unwrap();
        assert_eq!(store.get_telegram_offset().unwrap(), None);
        store.set_telegram_offset(12345).unwrap();
        assert_eq!(store.get_telegram_offset().unwrap(), Some(12345));
        store.set_telegram_offset(12350).unwrap();
        assert_eq!(store.get_telegram_offset().unwrap(), Some(12350));
    }
}
