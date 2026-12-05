/* Zeroth — the facts the page renders. Data only: no behaviour, no styling.
   Every number here is transcribed from the repository or from the harness
   comparison table that ships with this redesign; `docs/website.md` says
   which is which. Loaded before site.js as a classic script, so the page
   still works from file:// and the CSP needs no inline script. */

window.ZEROTH_DATA = {
  /* ── the harness comparison ─────────────────────────────────────── */

  bench: {
    asOf: '0.27.0',
    /* `null` is the table's em dash: that harness was not measured on that
       metric, so it is excluded from that metric's ranking, never plotted as
       zero. */
    rows: [
      { id: 'zeroth', name: 'Zeroth 0.27', ready: 31.8, memIdle: 3.2, memAfter: 5.2, idle: 0.0, stream: 665, install: 7.06 },
      { id: 'litemiyu', name: 'LiteMiyu', ready: 36.4, memIdle: 4.0, memAfter: 5.0, idle: 0.0, stream: 486, install: 7.5 },
      { id: 'codex', name: 'Codex --no-daemon', ready: 76.9, memIdle: 37.4, memAfter: 37.9, idle: 0.4, stream: 1457, install: 444.3 },
      { id: 'pi', name: 'pi', ready: 415.9, memIdle: 90.7, memAfter: 93.9, idle: 0.0, stream: 1877, install: 127.2 },
      { id: 'opencode', name: 'OpenCode v2', ready: 613.9, memIdle: 286.4, memAfter: 305.6, idle: 200.1, stream: 3381, install: 231.6 },
      { id: 'omp', name: 'OMP', ready: 621.6, memIdle: 186.5, memAfter: 200.1, idle: 86.7, stream: 2618, install: 237.3 },
      { id: 'claudecode', name: 'Claude Code', ready: 832.9, memIdle: 142.2, memAfter: 156.3, idle: 69.8, stream: 1625, install: 401.4 },
      { id: 'minimax', name: 'MiniMax Code', ready: 1076.5, memIdle: 384.1, memAfter: 378.8, idle: 23.0, stream: 5946, install: 327.2 },
      { id: 'dsh', name: 'dsh + dsh-tui', ready: 2359.8, memIdle: 381.6, memAfter: 450.4, idle: 330.3, stream: 9401, install: 1293.2 },
      { id: 'mimo', name: 'MiMo Code', ready: null, memIdle: null, memAfter: null, idle: null, stream: null, install: 101.6 },
    ],

    metrics: [
      {
        id: 'ready',
        name: '热启动 ready',
        short: '启动',
        unit: 'ms',
        digits: 1,
        what: '从启动到可以输入。',
      },
      {
        id: 'memory',
        name: '内存',
        short: '内存',
        unit: 'MB',
        digits: 1,
        pair: true,
        what: '空闲 → 一轮之后。Zeroth 一行是 vmmap physical footprint，不是 RSS。',
      },
      {
        id: 'idle',
        name: '空闲 CPU',
        short: '空闲',
        unit: 'ms / 10 s',
        digits: 1,
        what: '十秒无输入烧掉的 CPU。',
      },
      {
        id: 'stream',
        name: '流式 CPU',
        short: '流式',
        unit: 'ms',
        digits: 0,
        what: '20 s / 1000 token 的流式负载。',
      },
      {
        id: 'install',
        name: '安装体积',
        short: '体积',
        unit: 'MB',
        digits: 2,
        what: '安装包大小。',
      },
    ],

    /* The same machine, one release earlier — the row Zeroth had before the
       size-first profile. */
    previous: {
      ready: 31.8,
      memIdle: 5.3,
      memAfter: 5.8,
      idle: 0.0,
      stream: 728,
      install: 21.5,
    },

    findings: [
      { metric: 'install', text: '单文件 7.06 MB，零运行时依赖。' },
      { metric: 'ready', text: '31.8 ms 热启动，打开终端即输入。' },
      { metric: 'idle', text: '空闲期 0 次唤醒，不空转耗电。' },
      { metric: 'stream', text: '665 ms 流式负载，全速输出不掉帧。' },
      { metric: 'memory', text: '空闲仅 3.2 MB，一轮对话后约 5.2 MB。' },
    ],

    caveats: [
      '所有数据均在同一台 macOS 测试机实测记录。',
      'Zeroth 为 0.27.0 正式发布构建，其余工具为同机公开版本。',
      '因各工具启动机制与计时口径略有差异，跨行对比仅供量级与趋势参考。',
      '内存列展示物理占用变化（空闲 → 一轮对话后），未测项以 — 标出。',
    ],

    zerothNote:
      '功能完整保留，重点压缩了二进制体积、流式渲染开销与空闲常驻内存。',
  },

  /* ── the nine spinner styles, frames from the app ──────────────── */

  spinners: [
    { id: 'comet', name: 'comet', ms: 80, frames: ['(●•·   )', '(•●    )', '(·•●   )', '( ·•●  )', '(  ·•● )', '(   ·•●)', '(    ●•)', '(   ●•·)', '(  ●•· )', '( ●•·  )'], desc: '彗星在两堵暗墙之间来回扫' },
    { id: 'gravity', name: 'gravity', ms: 80, track: true, desc: '一颗球沿盲文轨道弹跳，撞墙折返' },
    { id: 'wave', name: 'wave', ms: 80, track: true, desc: '一道波沿同一条轨道滚过去再滚回来' },
    { id: 'sparkle', name: 'sparkle', ms: 120, frames: ['·', '✢', '✳', '✶', '✻', '✽', '✻', '✶', '✳', '✢'], desc: '一点火花开成一朵星，再收回去' },
    { id: 'dots', name: 'dots', ms: 80, frames: ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'], desc: '经典的盲文点阵，转一圈' },
    { id: 'blocks', name: 'blocks', ms: 150, frames: ['▙', '▛', '▜', '▟'], desc: '象限方块字形，转着走' },
    { id: 'pulse', name: 'pulse', ms: 1000, frames: ['●'], desc: '一个点从暗呼吸到亮，像正在跑的工具' },
    { id: 'bars', name: 'bars', ms: 60, frames: ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█', '▇', '▆', '▅', '▄', '▃', '▂'], desc: '一根柱像电平表一样起落' },
    { id: 'line', name: 'line', ms: 100, frames: ['|', '/', '-', '\\'], desc: '经典的 ASCII 转线，任何字体都画得出' },
  ],

  /* ── the permission matrix ─────────────────────────────────────── */

  gate: {
    modes: [
      { id: 'manual', name: 'manual', desc: '每一次改动和每一条命令都先问你。' },
      { id: 'edit', name: 'edit', desc: '改动直接执行；命令要问，直到进白名单。' },
      { id: 'auto', name: 'auto', desc: '改动直接执行；命令交给分类器审。' },
      { id: 'master', name: 'master', desc: '全部直接执行，没有提示也没有分类器。' },
    ],
    kinds: [
      { id: 'write', name: '文件改动', call: 'Edit(src/auth/login.rs)' },
      { id: 'bash', name: '命令', call: 'Bash(cargo test --lib auth)' },
      { id: 'read', name: '只读', call: 'Read(src/auth/login.rs)' },
    ],
    /* verdict: ask 问你 · run 直接执行 · review 分类器审 */
    matrix: {
      manual: { write: 'ask', bash: 'ask', read: 'run' },
      edit: { write: 'run', bash: 'ask', read: 'run' },
      auto: { write: 'run', bash: 'review', read: 'run' },
      master: { write: 'run', bash: 'run', read: 'run' },
    },
    notes: {
      manual: 'Claude Code 的默认姿态，也是唯一不会对「什么算安全」判断错的那一档。',
      edit: '对应 Claude Code 的「自动接受编辑」。',
      auto: '会话默认这一档；分类器自己出错时退回普通提示。',
      master: '对应 Claude Code 的 bypass-permissions。',
    },
  },

  /* ── nine providers ────────────────────────────────────────────── */

  providers: {
    groups: [
      { id: 'key', name: 'API key', count: 6 },
      { id: 'local', name: '本地服务器', count: 3 },
    ],
    items: [
      { name: 'Anthropic', file: 'claude', group: 'key' },
      { name: 'OpenRouter', file: 'openrouter', group: 'key' },
      { name: 'DeepSeek', file: 'deepseek', group: 'key' },
      { name: 'Cline', file: 'cline', group: 'key' },
      { name: 'OpenCode Go', file: 'opencode', group: 'key' },
      { name: 'Ollama Cloud', file: 'ollama', group: 'key' },
      { name: 'Ollama', file: 'ollama', group: 'local' },
      { name: 'LM Studio', file: 'lmstudio', group: 'local' },
      { name: 'llama.cpp', file: 'llama-cpp', group: 'local' },
    ],
  },

  /* ── eleven terminal palettes ──────────────────────────────────── */

  themes: [
    { id: 'zeroth', name: 'Zeroth' },
    { id: 'macchiato', name: 'Catppuccin Macchiato' },
    { id: 'frappe', name: 'Catppuccin Frappé' },
    { id: 'latte', name: 'Catppuccin Latte' },
    { id: 'onedark', name: 'One Dark' },
    { id: 'dracula', name: 'Dracula' },
    { id: 'nord', name: 'Nord' },
    { id: 'gruvbox', name: 'Gruvbox' },
    { id: 'solarized', name: 'Solarized' },
    { id: 'monokai', name: 'Monokai' },
    { id: 'ansi', name: 'Terminal' },
  ],

  /* ── the example session §03 renders three ways ────────────────── */

  session: {
    prompt: '给 verify_token 加上过期检查',
    events: [
      { id: 'ask', kind: '用户', target: '给 verify_token 加上过期检查', result: '一轮开始' },
      { id: 'read', kind: 'Read', target: 'src/auth/login.rs', result: '41 行' },
      { id: 'edit', kind: 'Edit', target: 'src/auth/login.rs', result: '+4 −1' },
      { id: 'bash', kind: 'Bash', target: 'cargo test --lib auth', result: '12 passed' },
      { id: 'say', kind: '回答', target: '过期检查加在 decode 之后', result: '一轮结束' },
    ],
    diff: {
      path: 'src/auth/login.rs',
      plus: 4,
      minus: 1,
      lines: [
        { sign: ' ', gutter: 41, text: 'fn verify_token(raw: &str) -> Result<Claims> {' },
        { sign: ' ', gutter: 42, text: '    let token = raw.trim();' },
        { sign: '-', gutter: 43, text: '    let claims = decode(&token)?;' },
        { sign: '+', gutter: 43, text: '    let claims = decode(token)?;' },
        { sign: '+', gutter: 44, text: '    if claims.exp <= now() {' },
        { sign: '+', gutter: 45, text: '        return Err(Error::Expired);' },
        { sign: '+', gutter: 46, text: '    }' },
        { sign: ' ', gutter: 47, text: '    Ok(claims)' },
        { sign: ' ', gutter: 48, text: '}' },
      ],
    },
  },
};
