//! 负责把供应商 API 密钥持久化到磁盘的极简 `.env` 读写层
//! （见 docs/providers/llm.md）。
//!
//! `/login` 引导流程拿到密钥后写在这里，重启后依然可用。入口（`main.rs`）在
//! 启动时载入该文件，解析密钥时作为兜底——真实的进程环境变量仍然优先。解析
//! 本身是纯函数；落盘统一走 [`EnvFile::update`] 这个原子文件边界，登录与后台
//! 刷新都会用到它；后者经由 [`EnvFile::update_if`]，只在认出旧值时才覆盖。
//!
//! 语法取 `.env` 的常见子集：`KEY=VALUE` 行、`#` 注释、空行、可选的
//! `export ` 前缀，以及成对的外层引号（双引号内识别 `\"`/`\\`/`\n`/`\t`，
//! 单引号内一律原样）。[`upsert`](EnvFile::upsert) 只就地重写目标键，其余行
//! （包括注释）一个字节都不动，手改过的文件可以原样往返。

/// 解析后的 `.env`：按文件顺序保存 `KEY=VALUE`。注释和空行只存在于文本层
/// （只有 [`upsert`](EnvFile::upsert) 会保留它们），内存视图里看不到。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvFile {
    vars: Vec<(String, String)>,
}

const EXPORT_PREFIX: &str = "export ";

impl EnvFile {
    /// 写入一个供应商凭据，返回写后的完整文件内容。
    ///
    /// 本进程内的“读—合并—替换”是串行的，多个供应商同时刷新时不会互相
    /// 吞掉数值；替换前会先把私有临时文件同步到磁盘，再原子地覆盖存储——
    /// 覆盖的是软链接指向的真实文件，所以链接本身得以保留。
    ///
    /// # Errors
    /// 存储不可读时原样返回文件系统错误，既不替换也不截断既有文件；替换
    /// 写入失败同样不会留下半截内容。
    pub fn update(path: &std::path::Path, key: &str, value: &str) -> std::io::Result<String> {
        // 谓词接受任何现值，因此条件版必然落笔。
        let written = Self::update_if(path, key, value, |_| true)?;
        Ok(written.unwrap_or_default())
    }

    /// 与 [`update`](Self::update) 相同，只是先问 `replaces`：它拿到此刻存储
    /// 里该键的解析值（键尚不存在、甚至文件尚不存在时为 `None`），返回真才
    /// 写。检查与写入属于同一次串行读改写，所以两者之间别的写入者落下的值
    /// 不会被抹掉。返回写后的文件文本；保留原值则返回 `None`。
    ///
    /// 这正是另一个进程迟到的回写所依赖的语义：读取之后、写入之前被别人存
    /// 下的新值会被留住，而不是被旧回写覆盖。
    ///
    /// # Errors
    /// 同 [`update`](Self::update)。
    pub fn update_if(
        path: &std::path::Path,
        key: &str,
        value: &str,
        replaces: impl FnOnce(Option<&str>) -> bool,
    ) -> std::io::Result<Option<String>> {
        rewrite_locked(path, |current| {
            let parsed = Self::parse(current);
            replaces(parsed.get(key)).then(|| Self::upsert(current, key, value))
        })
    }

    /// 该供应商是否被显式断开过——哪怕 shell 里还导出着凭据。登录会清掉
    /// 标记。细节见 `docs/providers/credential-lifecycle.md`。
    #[must_use]
    pub fn is_disabled(&self, provider: &str) -> bool {
        self.get(&logout_marker(provider))
            .is_some_and(|flag| flag == "1")
    }

    /// 多个供应商共用的那份凭据是否已被移除。
    #[must_use]
    pub fn key_disabled(&self, key: &str) -> bool {
        self.get(&disabled_key_marker(key))
            .is_some_and(|flag| flag == "1")
    }

    /// 删除某个连接保存的凭据及其别名，并在用户重新登录前屏蔽环境变量兜底。
    ///
    /// # Errors
    /// 读取、加锁或原子写入失败都会返回错误；更新成功之前不会报告凭据已移除。
    pub fn disconnect(
        path: &std::path::Path,
        provider: &str,
        key: &str,
        aliases: &[&str],
    ) -> std::io::Result<String> {
        let mut doomed: Vec<&str> = Vec::with_capacity(aliases.len() + 1);
        doomed.push(key);
        doomed.extend_from_slice(aliases);
        let written = rewrite_locked(path, |current| {
            let stripped = remove_keys(current, &doomed);
            let marked = Self::upsert(&stripped, &logout_marker(provider), "1");
            Some(Self::upsert(&marked, &disabled_key_marker(key), "1"))
        })?;
        Ok(written.unwrap_or_default())
    }

    /// 保存一个连接，并在同一次更新里清掉它对应的登出标记。
    ///
    /// # Errors
    /// 读取、加锁或原子写入失败时返回错误。
    pub fn activate(
        path: &std::path::Path,
        provider: &str,
        key: &str,
        value: &str,
    ) -> std::io::Result<String> {
        let written = rewrite_locked(path, |current| {
            let cleared = remove_keys(
                current,
                &[&logout_marker(provider), &disabled_key_marker(key)],
            );
            // 重复定义也要一并删掉：若只删第一处，下一次登出或登录就会翻出
            // 更旧的影子凭据。
            let deduplicated = remove_keys(&cleared, &[key]);
            Some(Self::upsert(&deduplicated, key, value))
        })?;
        Ok(written.unwrap_or_default())
    }

    /// 把 `.env` 文本解析成键值对。坏行（没有 `=`、键名不合法）直接跳过而非
    /// 报错——残缺的文件仍能贡献它读得懂的那些键。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self {
            vars: text
                .lines()
                .filter_map(|line| {
                    let (name, raw) = assigned_key(line)?;
                    Some((name.to_owned(), decode_value(raw)))
                })
                .collect(),
        }
    }

    /// 取 `key` 的值，未设置时为 `None`。**第一处**定义生效（与
    /// [`upsert`](Self::upsert) 只重写第一处的规则一致），重复键的读取因而
    /// 前后统一。
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars
            .iter()
            .find_map(|(name, value)| (name == key).then_some(value.as_str()))
    }

    /// `key` 是否存在且值非空？
    #[must_use]
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some_and(|value| !value.is_empty())
    }

    /// 重写 `text`，让 `key` 对应 `value`，返回新的文件内容。
    ///
    /// `key` 已有行时就地替换（位置与其余各行都保持不变），否则在末尾追加
    /// 一行 `KEY=VALUE`。结果总以换行收尾。需要引号的值（空串、含空白、
    /// `#`、引号）用双引号包裹并转义；普通 API 密钥裸写。
    #[must_use]
    pub fn upsert(text: &str, key: &str, value: &str) -> String {
        let replacement = format!("{key}={}", encode_value(value));
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        match lines
            .iter()
            .position(|line| assigned_key(line).map(|(k, _)| k) == Some(key))
        {
            Some(at) => {
                // 原本带 `export ` 的行保持导出形式：与周边注释一样，文件的
                // 形态不该被这次改写动到。
                let exported = lines[at].trim_start().starts_with(EXPORT_PREFIX);
                lines[at] = if exported {
                    format!("{EXPORT_PREFIX}{replacement}")
                } else {
                    replacement
                };
            }
            None => lines.push(replacement),
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }
}

/// 把一行拆成 `(键, 原始值)`：仅当它是 `KEY=…` 赋值（可带 `export ` 前缀）
/// 时返回；注释、空行以及键名不合法的行一律为 `None`。原始值是首个 `=` 之后
/// 尚未解析的剩余部分（引号和两侧空白都还在）。
fn assigned_key(line: &str) -> Option<(&str, &str)> {
    let body = line.trim_start();
    if body.is_empty() || body.starts_with('#') {
        return None;
    }
    let body = body.strip_prefix(EXPORT_PREFIX).unwrap_or(body);
    let (name, raw) = body.split_once('=')?;
    let name = name.trim();
    valid_env_name(name).then_some((name, raw))
}

fn logout_marker(provider: &str) -> String {
    let escaped: String = provider.bytes().map(|byte| format!("{byte:02X}")).collect();
    format!("ZEROTH_LOGGED_OUT_{escaped}")
}

fn disabled_key_marker(key: &str) -> String {
    format!("ZEROTH_CREDENTIAL_DISABLED_{key}")
}

/// 删掉 `keys` 中任一键的赋值行，保留其余文本（含注释与空行）。什么都不剩
/// 时返回空串，否则以单个换行收尾。
fn remove_keys(text: &str, keys: &[&str]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        if assigned_key(line).is_none_or(|(name, _)| !keys.contains(&name)) {
            kept.push(line);
        }
    }
    if kept.is_empty() {
        return String::new();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

/// 读存储；文件不存在视作空内容，其余错误照常上报。
fn read_store(path: &std::path::Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

/// 解析存储的真实落点：已存在的软链接展开到它指向的文件；尚不存在时先按
/// 0700 逐级建好父目录，再拼出目标路径。
fn store_target(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        Err(_) => {
            let parent = path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(parent)?;
            let file_name = path
                .file_name()
                .ok_or_else(|| std::io::Error::other("credential store has no file name"))?;
            Ok(std::fs::canonicalize(parent)?.join(file_name))
        }
    }
}

fn with_suffix(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{suffix}"));
    path.with_file_name(name)
}

/// 独立的锁文件（独立 inode）：存储被原子替换后锁依旧有效，进程崩溃时内核
/// 也会释放 flock。加锁失败绝不退化成无锁刷新。
struct FileLock(std::fs::File);

impl FileLock {
    fn acquire(path: &std::path::Path, timeout: std::time::Duration) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        let give_up_at = std::time::Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= give_up_at {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            zeroth_state::i18n::app::credential_store_busy(),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// 进程内串行化 + 跨进程文件锁之下的一次读改写。`change` 返回 `None` 表示
/// 放弃本次写入（此时不碰磁盘）。
fn rewrite_locked(
    path: &std::path::Path,
    change: impl FnOnce(&str) -> Option<String>,
) -> std::io::Result<Option<String>> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let target = store_target(path)?;
    let _file_lock = FileLock::acquire(
        &with_suffix(&target, "lock"),
        std::time::Duration::from_secs(2),
    )?;
    let before = read_store(&target)?;
    let Some(after) = change(&before) else {
        return Ok(None);
    };
    persist_private(&target, &after)?;
    Ok(Some(after))
}

/// 一份轮换凭据的跨进程事务。锁只包围改写；登出流程从不为这把网络级别的锁
/// 排队等待。
pub struct RefreshLease {
    _lock: Option<FileLock>,
    path: Option<std::path::PathBuf>,
    key: String,
    token: String,
}

impl RefreshLease {
    pub fn acquire(
        path: Option<std::path::PathBuf>,
        key: &str,
        fallback: &str,
    ) -> crate::wire::Result<Self> {
        let Some(store) = path else {
            return Ok(Self {
                _lock: None,
                path: None,
                key: key.to_owned(),
                token: fallback.to_owned(),
            });
        };
        let store = store_target(&store).map_err(store_error)?;
        let held = FileLock::acquire(
            &with_suffix(&store, &format!("refresh-{key}.lock")),
            std::time::Duration::from_secs(35),
        )
        .map_err(store_error)?;
        let env = EnvFile::parse(&read_store(&store).map_err(store_error)?);
        if env.key_disabled(key) {
            return Err(disconnected());
        }
        let token = match env.get(key) {
            Some(live) if !live.is_empty() => live.to_owned(),
            _ => fallback.to_owned(),
        };
        Ok(Self {
            _lock: Some(held),
            path: Some(store),
            key: key.to_owned(),
            token,
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn ensure_enabled(&self) -> crate::wire::Result<()> {
        let Some(store) = self.path.as_ref() else {
            return Ok(());
        };
        let env = EnvFile::parse(&read_store(store).map_err(store_error)?);
        if env.key_disabled(&self.key) {
            return Err(disconnected());
        }
        Ok(())
    }
}

fn disconnected() -> crate::wire::LlmError {
    crate::wire::LlmError::Decode(zeroth_state::i18n::app::connection_signed_out().to_string())
}

fn store_error(error: std::io::Error) -> crate::wire::LlmError {
    crate::wire::LlmError::Decode(zeroth_state::i18n::app::credential_store_error(
        &error.to_string(),
    ))
}

fn active_store() -> &'static std::sync::Mutex<Option<std::path::PathBuf>> {
    static STORE: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);
    &STORE
}

fn provider_keys() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static KEYS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    KEYS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 登记供应商文件里的凭据变量名，包含用户自己的覆盖项。
pub fn set_provider_keys(keys: impl IntoIterator<Item = (String, String)>) {
    *provider_keys().lock().unwrap_or_else(|e| e.into_inner()) = keys.into_iter().collect();
}

pub fn provider_key(provider: &str) -> Option<String> {
    provider_keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(provider)
        .cloned()
}

/// 登记发请求前要复查的存储路径：别的进程里登出后，已经建好的模型配置也会
/// 随之失效。
pub fn set_store_path(path: std::path::PathBuf) {
    *active_store().lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

pub fn ensure_connection_enabled(provider: &str) -> crate::wire::Result<()> {
    let store = active_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(store) = store else {
        return Ok(());
    };
    let env = EnvFile::parse(&read_store(&store).map_err(store_error)?);
    let key = provider_keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(provider)
        .cloned();
    if env.is_disabled(provider) || key.is_some_and(|name| env.key_disabled(&name)) {
        return Err(disconnected());
    }
    Ok(())
}

fn warnings() -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, String)>> {
    static WARNINGS: std::sync::Mutex<Vec<(std::path::PathBuf, String)>> =
        std::sync::Mutex::new(Vec::new());
    &WARNINGS
}

/// 取走某个存储累积的持久化告警，供 TUI 弹出提示或 headless 写到 stderr。
/// 消息里从不包含令牌内容。
pub fn take_credential_warnings(path: &std::path::Path) -> Vec<String> {
    let mut queued = warnings().lock().unwrap_or_else(|e| e.into_inner());
    let (taken, rest): (Vec<_>, Vec<_>) = queued.drain(..).partition(|(store, _)| store == path);
    *queued = rest;
    taken.into_iter().map(|(_, message)| message).collect()
}

pub fn persist_rotation(path: &std::path::Path, key: &str, rotated: &str, chain: &[&str]) -> bool {
    let outcome = rewrite_locked(path, |text| {
        let env = EnvFile::parse(text);
        let chain_current = env
            .get(key)
            .is_none_or(|held| held.is_empty() || chain.contains(&held));
        (!env.key_disabled(key) && chain_current).then(|| EnvFile::upsert(text, key, rotated))
    });
    match outcome {
        Ok(written) => written.is_some(),
        Err(error) => {
            let notice = (
                path.to_path_buf(),
                zeroth_state::i18n::app::refresh_save_failed(key, error.to_string().as_str()),
            );
            let mut queued = warnings().lock().unwrap_or_else(|e| e.into_inner());
            if !queued.contains(&notice) {
                queued.push(notice);
            }
            false
        }
    }
}

/// 合法的环境变量名：首字符为字母或 `_`，其后只允许字母、数字和 `_`。
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// 去掉成对的外层引号（先裁掉外侧空白）。双引号内展开 `\"`/`\\`/`\n`/`\t`
/// 等转义；单引号内原样保留；未加引号的值裁掉空白后返回。
fn decode_value(raw: &str) -> String {
    let value = raw.trim();
    if value.len() >= 2 {
        let (head, tail) = (value.as_bytes()[0], value.as_bytes()[value.len() - 1]);
        let inner = &value[1..value.len() - 1];
        if head == b'"' && tail == b'"' {
            return expand_escapes(inner);
        }
        if head == b'\'' && tail == b'\'' {
            return inner.to_string();
        }
    }
    value.to_string()
}

/// 展开双引号内部的转义：`\"`、`\\`、`\n`、`\t`、`\r`；不认识的转义连同
/// 反斜杠原样保留。
fn expand_escapes(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut pending = inner.chars();
    while let Some(c) = pending.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match pending.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(unknown) => {
                out.push('\\');
                out.push(unknown);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// `value` 是否必须加引号才能原样往返？（空串，或含空白、`#`、引号字符。）
/// 普通 API 密钥都不需要。
fn requires_quotes(value: &str) -> bool {
    value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\''))
}

/// 给值套上双引号，并转义反斜杠、双引号以及 [`expand_escapes`] 会读回的
/// 控制字符（`\n`/`\t`/`\r`）——引号里若留一个真实换行，整个文件会被撕成
/// 两行无法解析的内容。
fn encode_value(value: &str) -> String {
    if !requires_quotes(value) {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// 读取 secrets 文件（`docs/state/secrets.md`）：文件缺失等于空存储。
///
/// # Errors
/// 读不出来或解析失败时，返回一条点名该文件的错误——守卫文件宁可吵闹，
/// 也不能悄悄当成空。
pub fn load_secrets_file(
    path: &std::path::Path,
) -> Result<zeroth_model::secrets::SecretStore, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(zeroth_state::i18n::app::store_read_failed(
                &path.display().to_string(),
                &error.to_string(),
            ));
        }
    };
    zeroth_model::secrets::parse_secrets_file(&text).map_err(|error| {
        zeroth_state::i18n::app::store_parse_failed(&path.display().to_string(), &error.to_string())
    })
}

/// 修改 secrets 文件（`docs/state/secrets.md`）：在进程级互斥锁下完成一次
/// 读改写，两个会话因此不会弄丢彼此的 secret；写入走与 `.env` 相同的路径——
/// 先写同步过的临时文件，再改名，权限仅所有者可读写。无法解析的文件会被
/// **拒绝，绝不覆盖**；`change` 自身拒绝（比如名字已被占用）时同样不落笔。
/// 返回新的存储以及 `change` 的返回值。
///
/// # Errors
/// 拒绝原因：文件自身的错误、`change` 返回的错误，或写入错误。
pub fn update_secrets_file<R>(
    path: &std::path::Path,
    change: impl FnOnce(&mut zeroth_model::secrets::SecretStore) -> Result<R, String>,
) -> Result<(zeroth_model::secrets::SecretStore, R), String> {
    static UPDATES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _update = UPDATES.lock().unwrap_or_else(|error| error.into_inner());
    let mut store =
        load_secrets_file(path).map_err(|error| zeroth_state::i18n::app::store_fix_hint(&error))?;
    let result = change(&mut store)?;
    let rendered = zeroth_model::secrets::format_secrets_file(&store);
    persist_private(path, &rendered).map_err(|error| {
        zeroth_state::i18n::app::store_write_failed(&path.display().to_string(), &error.to_string())
    })?;
    Ok((store, result))
}

/// 用 `text` 替换 `path` 指向的文件，且只让所有者可读写：先在旁边写一个
/// 已同步的临时文件，再改名覆盖。这里从不“截断后重写”，所以任何一步失败
/// 旧文件都完好无损。写入会**穿过**软链接：从 dotfiles 仓库链接进来的存储
/// 仍留在原处——改名替换的是链接指向的文件，而不是链接本身。尚不存在的
/// 文件会在它被命名的位置创建出来。
fn persist_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};

    let target = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error),
    };
    let parent = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    std::fs::create_dir_all(&parent)?;
    // Unix 上 NamedTempFile 一创建就是 0600，任何密钥字节写下之前权限就已经
    // 收紧；最终替换还会顺手矫正旧存储过宽的权限。
    let mut staging = tempfile::NamedTempFile::new_in(&parent)?;
    staging.write_all(text.as_bytes())?;
    staging.as_file().sync_all()?;
    staging.persist(target).map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(&parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logout_removes_aliases_and_masks_environment_fallbacks_until_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(".env");
        let original =
            "# keep\nTOKEN=first\nexport TOKEN=duplicate\nOLD_TOKEN=old\nOTHER=untouched\n";
        std::fs::write(&store, original).unwrap();

        let after_logout =
            EnvFile::disconnect(&store, "example-account", "TOKEN", &["OLD_TOKEN"]).unwrap();
        let env = EnvFile::parse(&after_logout);
        assert!(
            after_logout.starts_with("# keep\n"),
            "comments survive: {after_logout:?}"
        );
        assert!(env.is_disabled("example-account"));
        assert_eq!(env.get("TOKEN"), None);
        assert_eq!(env.get("OLD_TOKEN"), None);
        assert_eq!(env.get("OTHER"), Some("untouched"));

        assert!(!persist_rotation(
            &store,
            "TOKEN",
            "late-refresh",
            &["first"]
        ));
        let on_disk = EnvFile::parse(&std::fs::read_to_string(&store).unwrap());
        assert_eq!(
            on_disk.get("TOKEN"),
            None,
            "a late refresh must not resurrect a logout"
        );

        let after_login =
            EnvFile::activate(&store, "example-account", "TOKEN", "signed-in-again").unwrap();
        let env = EnvFile::parse(&after_login);
        assert!(!env.is_disabled("example-account"));
        assert_eq!(env.get("TOKEN"), Some("signed-in-again"));
        assert!(persist_rotation(
            &store,
            "TOKEN",
            "rotated",
            &["signed-in-again"]
        ));
    }

    #[test]
    fn refresh_uses_the_latest_token_and_logout_stops_its_result() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(".env");
        EnvFile::update(&store, "TOKEN", "another-process-rotated").unwrap();

        let lease = RefreshLease::acquire(Some(store.clone()), "TOKEN", "stale-in-memory").unwrap();
        assert_eq!(lease.token(), "another-process-rotated");

        EnvFile::disconnect(&store, "example", "TOKEN", &[]).unwrap();
        assert!(
            lease.ensure_enabled().is_err(),
            "logout revokes an open lease"
        );
        drop(lease);
        assert!(RefreshLease::acquire(Some(store), "TOKEN", "stale-in-memory").is_err());
    }

    #[test]
    fn failed_rotation_is_reported_without_disclosing_the_credential() {
        let dir = tempfile::tempdir().unwrap();
        // 用目录冒充存储：写入必定失败。
        let store = dir.path().join("not-a-file");
        std::fs::create_dir(&store).unwrap();
        assert!(!persist_rotation(
            &store,
            "TOKEN",
            "DO-NOT-DISCLOSE",
            &["old-secret"]
        ));

        let notices = take_credential_warnings(&store);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("could not be saved"));
        assert!(!notices[0].contains("DO-NOT-DISCLOSE"));
        assert!(!notices[0].contains("old-secret"));
        assert!(
            take_credential_warnings(&store).is_empty(),
            "a notice is taken once"
        );
    }

    #[test]
    fn logout_markers_distinguish_provider_ids_that_sanitize_alike() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join(".env");
        let text = EnvFile::disconnect(&store, "a-b", "TOKEN", &[]).unwrap();
        let env = EnvFile::parse(&text);
        assert!(env.is_disabled("a-b"));
        assert!(
            !env.is_disabled("a_b"),
            "the marker encodes the id byte-for-byte"
        );
    }

    #[test]
    fn credential_store_process_worker() {
        let Some(handle) = std::env::var_os("ZEROTH_TEST_CREDENTIAL_STORE") else {
            return;
        };
        let path = std::path::PathBuf::from(handle);
        std::fs::write(path.with_extension("ready"), b"ready").unwrap();
        EnvFile::update(&path, "TOKEN", "after").unwrap();
    }

    #[test]
    fn credential_store_updates_wait_for_another_process() {
        use std::time::{Duration, Instant};

        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join(".env");
        std::fs::write(&store, "TOKEN=before\n").unwrap();
        let lock = std::fs::File::create(tmp.path().join(".env.lock")).unwrap();
        lock.lock().unwrap();

        let mut invocation = std::process::Command::new(std::env::current_exe().unwrap());
        invocation
            .arg("--exact")
            .arg("keystore::tests::credential_store_process_worker")
            .env("ZEROTH_TEST_CREDENTIAL_STORE", &store)
            .stdout(std::process::Stdio::null());
        let mut child = invocation.spawn().unwrap();

        let flag = store.with_extension("ready");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !flag.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let got_there = flag.exists();
        std::thread::sleep(Duration::from_millis(150));
        let blocked_content = std::fs::read_to_string(&store).unwrap();
        drop(lock);

        assert!(child.wait().unwrap().success());
        assert!(got_there, "the child reached the credential update");
        assert_eq!(
            blocked_content, "TOKEN=before\n",
            "another process must not bypass the store lock"
        );
        assert_eq!(std::fs::read_to_string(&store).unwrap(), "TOKEN=after\n");
    }

    // ===== secrets 文件（docs/state/secrets.md）=====

    fn draft(name: &str, value: &str) -> zeroth_model::secrets::SecretDraft {
        zeroth_model::secrets::SecretDraft {
            name: name.to_owned(),
            original: None,
            context: String::new(),
            value: Some(zeroth_model::secrets::SecretValue::new(value)),
        }
    }

    #[test]
    fn a_missing_secrets_file_is_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        let store = load_secrets_file(&path).unwrap();
        assert!(store.is_empty(), "no file means no secrets, not an error");
    }

    #[test]
    fn secrets_are_written_owner_only_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("secrets.json");

        let (first, stored_name) = update_secrets_file(&path, |store| {
            store
                .apply(&draft("TOKEN", "sk-live-1234"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(stored_name, "TOKEN");
        assert_eq!(first.names(), ["TOKEN"]);

        let (second, ()) = update_secrets_file(&path, |store| {
            store
                .apply(&draft("PW", "hunter22"))
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(
            second.names(),
            ["TOKEN", "PW"],
            "the second write kept the first"
        );
        assert_eq!(load_secrets_file(&path).unwrap(), second);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let metadata = std::fs::metadata(&path).unwrap();
            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o600,
                "only the owner may read the store"
            );
        }
    }

    #[test]
    fn an_unparseable_secrets_file_is_refused_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        let garbage = "{ hand-edited, broken";
        std::fs::write(&path, garbage).unwrap();

        let complaint = load_secrets_file(&path).unwrap_err();
        assert!(complaint.contains("secrets.json"), "{complaint}");

        let refused = update_secrets_file(&path, |store| {
            store
                .apply(&draft("TOKEN", "sk-live-1234"))
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert!(refused.contains("secrets.json"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            garbage,
            "the user's file survives"
        );
    }

    #[test]
    fn a_refused_change_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        assert_eq!(
            update_secrets_file::<()>(&path, |_| Err("taken".to_string())).unwrap_err(),
            "taken"
        );
        assert!(!path.exists(), "a refusal creates no file");
    }

    #[test]
    fn auth_cache_regression_updates_do_not_replace_an_unreadable_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let raw = [0xff, 0xfe, 0xfd];
        std::fs::write(&path, raw).unwrap();
        assert!(EnvFile::update(&path, "TOKEN", "new").is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            raw,
            "the old bytes are untouched"
        );
    }

    #[test]
    fn auth_cache_regression_parallel_credential_updates_preserve_every_key() {
        const WRITERS: usize = 32;
        const ROUNDS: usize = 8;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "# existing comment\nUNCHANGED=keep\n").unwrap();
        let gate = std::sync::Barrier::new(WRITERS);

        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let gate = &gate;
                let path = &path;
                scope.spawn(move || {
                    gate.wait();
                    let key = format!("PROVIDER_{writer}");
                    for round in 0..ROUNDS {
                        let value = format!("revision-{round}");
                        EnvFile::update(path, &key, &value).unwrap();
                    }
                });
            }
        });

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# existing comment\n"));
        let parsed = EnvFile::parse(&text);
        assert_eq!(parsed.get("UNCHANGED"), Some("keep"));
        for writer in 0..WRITERS {
            let key = format!("PROVIDER_{writer}");
            assert_eq!(
                parsed.get(&key),
                Some("revision-7"),
                "writer {writer} lost a key"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn auth_cache_regression_updated_credentials_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "TOKEN=old\n").unwrap();
        let loose = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&path, loose).unwrap();

        let text = EnvFile::update(&path, "TOKEN", "new").unwrap();
        assert_eq!(text, "TOKEN=new\n");
        let tightened = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(
            tightened & 0o777,
            0o600,
            "the replacement tightens the mode"
        );
    }

    #[cfg(unix)]
    #[test]
    fn auth_cache_regression_updates_write_through_a_symlinked_store() {
        // 存储放在 dotfiles 仓库里，再软链接进配置目录：更新必须落到链接指向
        // 的文件，并且链接本身保留下来。若把它换成普通文件，存储就会悄悄脱离
        // 那个仓库——旧的“就地写入”恰恰不会这样。
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("secrets");
        std::fs::create_dir_all(&home).unwrap();
        let target = home.join("zeroth.env");
        std::fs::write(&target, "OTHER=keep\n").unwrap();
        let link = dir.path().join(".env");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let text = EnvFile::update(&link, "TOKEN", "new").unwrap();
        assert_eq!(text, "OTHER=keep\nTOKEN=new\n");

        let link_kind = std::fs::symlink_metadata(&link).unwrap().file_type();
        assert!(link_kind.is_symlink(), "the link is still a link");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            text,
            "the update landed in the file the link names"
        );
        let beside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(
            beside.iter().all(|name| name != "zeroth.env"),
            "nothing was written beside the link"
        );
    }

    #[test]
    fn auth_cache_regression_a_conditional_update_keeps_a_value_it_does_not_recognise() {
        // 后台线程回写的轮换值不能盖掉用户期间登录存下的令牌：只有谓词认可
        // 存储当前的值（解析后的值，或者键/文件尚不存在时的 `None`）才开写。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        let signed_in = "TOKEN='newer sign-in'\nOTHER=keep\n";
        std::fs::write(&path, signed_in).unwrap();

        let kept = EnvFile::update_if(&path, "TOKEN", "rotated", |current| {
            current.is_none_or(|c| c == "old")
        })
        .unwrap();
        assert_eq!(kept, None, "a value outside the chain is kept");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            signed_in,
            "nothing was written"
        );

        let written = EnvFile::update_if(&path, "TOKEN", "rotated", |current| {
            current == Some("newer sign-in")
        })
        .unwrap();
        assert_eq!(
            written.as_deref(),
            Some("TOKEN=rotated\nOTHER=keep\n"),
            "the predicate sees the parsed value and a match replaces it in place"
        );

        let added = EnvFile::update_if(&path, "FRESH", "value", |held| held.is_none()).unwrap();
        assert_eq!(
            added.as_deref(),
            Some("TOKEN=rotated\nOTHER=keep\nFRESH=value\n"),
            "an absent key reads as None"
        );

        let missing = dir.path().join("missing").join(".env");
        let created =
            EnvFile::update_if(&missing, "TOKEN", "first", |held| held.is_none()).unwrap();
        assert_eq!(
            created.as_deref(),
            Some("TOKEN=first\n"),
            "so does a missing store"
        );
        assert_eq!(std::fs::read_to_string(&missing).unwrap(), "TOKEN=first\n");
    }

    #[test]
    fn parses_simple_pairs() {
        let env = EnvFile::parse("OPENROUTER_API_KEY=sk-abc123\nFOO=bar\n");
        assert_eq!(env.get("FOO"), Some("bar"));
        assert_eq!(env.get("OPENROUTER_API_KEY"), Some("sk-abc123"));
        assert_eq!(env.get("MISSING"), None);
    }

    #[test]
    fn ignores_comments_and_blank_lines() {
        let env = EnvFile::parse("# a comment\n\n   \nKEY=value\n# trailing\n");
        assert_eq!(env.get("KEY"), Some("value"));
        // 注释行不会产生任何条目。
        assert!(env.get("# a comment").is_none());
        assert!(env.get("# trailing").is_none());
    }

    #[test]
    fn strips_an_export_prefix() {
        let env = EnvFile::parse("export SAMBANOVA_API_KEY=xyz\n");
        assert_eq!(env.get("SAMBANOVA_API_KEY"), Some("xyz"));
        assert_eq!(env.get("export SAMBANOVA_API_KEY"), None);
    }

    #[test]
    fn strips_surrounding_double_quotes_and_unescapes() {
        let env = EnvFile::parse("KEY=\"a \\\"quoted\\\" val\"\n");
        assert_eq!(env.get("KEY"), Some("a \"quoted\" val"));
    }

    #[test]
    fn single_quotes_are_verbatim() {
        let env = EnvFile::parse("KEY='no \\n escape'\n");
        assert_eq!(env.get("KEY"), Some("no \\n escape"));
    }

    #[test]
    fn a_value_with_an_equals_sign_keeps_everything_after_the_first() {
        // 类似 Base64 的密钥可能以 '=' 结尾。
        let env = EnvFile::parse("KEY=abc==\n");
        assert_eq!(env.get("KEY"), Some("abc=="));
    }

    #[test]
    fn invalid_keys_are_skipped() {
        let env = EnvFile::parse("1BAD=x\nno-equals-here\nGOOD=y\n");
        assert_eq!(env.get("GOOD"), Some("y"));
        assert!(env.get("1BAD").is_none());
        assert!(env.get("no-equals-here").is_none());
    }

    #[test]
    fn has_reports_non_empty() {
        let env = EnvFile::parse("SET=v\nEMPTY=\n");
        assert!(env.has("SET"));
        assert!(!env.has("EMPTY"));
        assert!(!env.has("MISSING"));
    }

    #[test]
    fn get_uses_the_first_occurrence() {
        let env = EnvFile::parse("K=first\nK=second\n");
        assert_eq!(env.get("K"), Some("first"));
    }

    #[test]
    fn upsert_appends_a_new_key_with_a_trailing_newline() {
        let out = EnvFile::upsert("EXISTING=1\n", "OPENROUTER_API_KEY", "sk-new");
        assert_eq!(out, "EXISTING=1\nOPENROUTER_API_KEY=sk-new\n");
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn upsert_into_empty_text_writes_one_line() {
        assert_eq!(EnvFile::upsert("", "K", "v"), "K=v\n");
    }

    #[test]
    fn upsert_replaces_a_key_in_place_preserving_other_lines() {
        let original = "# header comment\nA=1\nOPENROUTER_API_KEY=old\nB=2\n";
        let out = EnvFile::upsert(original, "OPENROUTER_API_KEY", "new");
        assert_eq!(out, "# header comment\nA=1\nOPENROUTER_API_KEY=new\nB=2\n");
        assert_eq!(out.lines().count(), original.lines().count());
    }

    #[test]
    fn upsert_preserves_blank_lines_and_comments_on_append() {
        let original = "A=1\n\n# note\n";
        let out = EnvFile::upsert(original, "B", "2");
        assert_eq!(out, "A=1\n\n# note\nB=2\n");
        assert!(out.starts_with(original));
    }

    #[test]
    fn upsert_quotes_a_value_that_needs_it() {
        assert_eq!(EnvFile::upsert("", "K", "has space"), "K=\"has space\"\n");
        assert_eq!(EnvFile::upsert("", "K", ""), "K=\"\"\n");
    }

    #[test]
    fn upsert_is_idempotent_and_round_trips_through_parse() {
        let out = EnvFile::upsert("", "OPENROUTER_API_KEY", "sk-round-trip");
        let reparsed = EnvFile::parse(&out);
        assert_eq!(reparsed.get("OPENROUTER_API_KEY"), Some("sk-round-trip"));
        // 同一个值再写一次，文件没有任何变化。
        let again = EnvFile::upsert(&out, "OPENROUTER_API_KEY", "sk-round-trip");
        assert_eq!(again, out);
    }

    #[test]
    fn upsert_recognises_an_exported_key_line() {
        // 原有的导出行就地替换，`export ` 前缀与文件里其他细节一样原样保留。
        let out = EnvFile::upsert("export K=old\n", "K", "new");
        assert_eq!(out, "export K=new\n");
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn upsert_of_a_value_with_newlines_round_trips() {
        // 编码时必须转义控制字符：引号里留一个真实换行，会把文件撕成两行无
        // 法解析的内容。
        let out = EnvFile::upsert("", "K", "a\nb\tc\r");
        assert_eq!(out.lines().count(), 1, "one line, not a torn file: {out:?}");
        let env = EnvFile::parse(&out);
        assert_eq!(env.get("K"), Some("a\nb\tc\r"));
    }
}
