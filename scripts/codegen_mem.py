#!/usr/bin/env python3
"""离线、真实 CLI 的代码生成内存压力测试，请在已激活的环境中运行。

python3 scripts/codegen_mem.py target/release/zeroth --lines 800 --turns 4

本地回环的 Chat Completions 替身会流式返回 TSX/CSS/JSON 的 write 调用；不消耗
任何 API key，也不会执行生成的代码。CLI 会写出一个一次性项目、保留对话记录，
依次打开两个浮层、改变窗口尺寸，最后清空。
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TSX_HEAD = [
    'import React, { useMemo, useState } from "react";',
    'import "./App.css";',
    'type Task = { id: number; title: string; done: boolean; priority: number };',
    'export default function TaskManager() {',
    '  const [tasks, setTasks] = useState<Task[]>([]);',
    '  const [query, setQuery] = useState("");',
    '  const active = useMemo(() => tasks.filter(t => !t.done), [tasks]);',
    '  return <main className="task-manager"><aside>Inbox · Today · Upcoming</aside>',
    '    <section><h1>Todoist style task manager</h1>',
]
TSX_TAIL = ['    </section></main>;', '}']
CSS_HEAD = [
    '.task-manager { display: grid; grid-template-columns: 240px 1fr; font: 14px system-ui; }',
    'aside { background: #faf8f6; padding: 24px; }',
    'section { max-width: 920px; padding: 32px; }',
]


def _tsx(lines, turn):
    task_rows = [
        f'      <button className="task row-{i}" onClick={{() => setQuery("task-{i}")}}>{{active.length}} Task {i} · version {turn}</button>'
        for i in range(lines)
    ]
    return "\n".join(TSX_HEAD + task_rows + TSX_TAIL) + "\n"


def _css(lines):
    rows = [
        f'.row-{i} {{ display: flex; padding: 12px; border-bottom: 1px solid #eeeeee; color: #334455; }}'
        for i in range(max(20, lines // 3))
    ]
    return "\n".join(CSS_HEAD + rows) + "\n"


def _manifest(turn):
    data = {
        'name': 'todoist-memory-fixture',
        'private': True,
        'version': f'0.0.{turn}',
        'scripts': {'dev': 'vite', 'build': 'tsc -b && vite build'},
        'dependencies': {'react': '^19.0.0', 'react-dom': '^19.0.0'},
        'devDependencies': {'vite': '^6.0.0', 'typescript': '^5.0.0'},
    }
    return json.dumps(data, indent=2) + "\n"


def render_files(lines, turn):
    """构造本轮要写入磁盘的三个文件，内容随轮次与行数变化。"""
    return [
        ('src/App.tsx', _tsx(lines, turn)),
        ('src/App.css', _css(lines)),
        ('package.json', _manifest(turn)),
    ]


def read_memory(pid):
    """从 /proc 读取目标进程的几项常驻内存指标（单位 KiB）。"""
    metrics = {}
    for key, pattern in (
        ('rss_kib', r'^VmRSS:\s+(\d+)'),
        ('peak_kib', r'^VmHWM:\s+(\d+)'),
        ('anon_kib', r'^RssAnon:\s+(\d+)'),
        ('file_kib', r'^RssFile:\s+(\d+)'),
    ):
        found = re.search(pattern, Path(f'/proc/{pid}/status').read_text(), re.M)
        if found:
            metrics[key] = int(found.group(1))
    return metrics


class ChatStub(BaseHTTPRequestHandler):
    """最小化的 Chat Completions 服务端：模型列表 + SSE 流式回复。"""
    protocol_version = 'HTTP/1.1'
    lines = 0
    pace_ms = 1
    sessions = 0
    seen = None
    root = None

    def log_message(self, *_):
        pass

    def _reply_json(self, raw):
        self.send_response(200)
        self.send_header('content-type', 'application/json')
        self.send_header('content-length', str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _sse(self, delta, finish=None):
        event = {'choices': [{'delta': delta, 'finish_reason': finish}]}
        self.wfile.write(('data: ' + json.dumps(event) + '\n\n').encode())
        self.wfile.flush()

    def do_GET(self):
        self._reply_json(b'{"object":"list","data":[{"id":"memory-fixture-model","context_length":1000000}]}')

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get('content-length') or 0))
        messages = json.loads(raw)['messages']
        self.seen.append({
            'last_role': messages[-1]['role'],
            'last_user_text': next((m.get('content') for m in reversed(messages) if m['role'] == 'user'), None),
        })
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.send_header('connection', 'close')
        self.end_headers()

        if messages[-1]['role'] != 'user':
            self._sse({'content': f'Task manager generation {self.sessions} is complete.\n'})
            self._sse({}, 'stop')
        else:
            type(self).sessions += 1
            turn = self.sessions
            self._sse({'content': 'Building a task manager with an inbox, tasks, priorities, and filters.\n\n'})
            for index, (path, content) in enumerate(render_files(self.lines, turn)):
                self._sse({'tool_calls': [{
                    'index': index,
                    'id': f'fixture_{turn}_{index}',
                    'type': 'function',
                    'function': {'name': 'write', 'arguments': ''},
                }]})
                arguments = json.dumps({'path': str(self.root / 'project' / path), 'content': content})
                for offset in range(0, len(arguments), 256):
                    self._sse({'tool_calls': [{'index': index, 'function': {'arguments': arguments[offset:offset + 256]}}]})
                    if self.pace_ms:
                        time.sleep(self.pace_ms / 1000)
            self._sse({}, 'tool_calls')
        self.wfile.write(b'data: [DONE]\n\n')
        self.wfile.flush()


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('binary', type=Path)
    cli.add_argument('--lines', type=int, default=800)
    cli.add_argument('--turns', type=int, default=4)
    cli.add_argument('--pace-ms', type=float, default=1)
    cli.add_argument('--output', type=Path)
    cli.add_argument('--keep', action='store_true')
    args = cli.parse_args()

    if args.lines < 1 or args.turns < 1 or not math.isfinite(args.pace_ms) or args.pace_ms < 0:
        cli.error('--lines/--turns must be positive and --pace-ms nonnegative')
    if not Path('/proc/self/status').exists():
        cli.error('this resident-memory probe requires Linux /proc')
    if shutil.which('tmux') is None:
        cli.error('tmux must be available on PATH')
    binary = args.binary.resolve(strict=True)
    if not os.access(binary, os.X_OK):
        cli.error('binary is not executable')

    scratch = Path(__file__).resolve().parent.parent / 'work'
    scratch.mkdir(exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='codegen-memory-', dir=scratch))
    for folder in ['cfg', 'sessions', 'skills', 'agents', 'project/src']:
        (root / folder).mkdir(parents=True, exist_ok=True)

    # 让完整的压力历史留在上下文里；fixture 不能因为生成源码超过阈值
    # 而额外发起一次摘要请求。
    (root / 'cfg' / 'settings.json').write_text('{"auto_compact": false}\n')

    sock = str(root / 'tmux.sock')
    requests = []

    ChatStub.lines = args.lines
    ChatStub.pace_ms = args.pace_ms
    ChatStub.seen = requests
    ChatStub.root = root
    server = ThreadingHTTPServer(('127.0.0.1', 0), ChatStub)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    providers = root / 'providers.toml'
    providers.write_text('[providers.fixture]\nname = "Memory fixture"\n[providers.fixture.kwargs]\napi_base = "http://127.0.0.1:%d/v1"\n' % server.server_port)
    overrides = {
        'NO_PROXY': '127.0.0.1', 'no_proxy': '127.0.0.1',
        'ZEROTH_CONFIG_DIR': str(root / 'cfg'), 'ZEROTH_SESSIONS_DIR': str(root / 'sessions'),
        'ZEROTH_SKILLS_DIR': str(root / 'skills'), 'ZEROTH_AGENTS_DIR': str(root / 'agents'),
        'ZEROTH_PROVIDERS_FILE': str(providers), 'ZEROTH_PROVIDER': 'fixture',
        'ZEROTH_MODEL': 'memory-fixture-model', 'FIXTURE_API_KEY': 'stand-in',
        'ZEROTH_HISTORY_FILE': '/dev/null', 'ZEROTH_CHECKPOINTS': '0',
        'ZEROTH_PROJECT_CONFIG': '0', 'ZEROTH_PROJECT_DOC_MAX_BYTES': '0',
        'ZEROTH_UPDATE_CHECK': '0', 'ZEROTH_TIPS': '0',
        'ZEROTH_PERMISSIONS': '0', 'ZEROTH_CONTEXT_WINDOW': '1000000',
    }
    # 隔离所有应用级变量与模型 key；运行时的代理、CA 信任等托管环境变量保持原样。
    inherited = {key: value for key, value in os.environ.items()
                 if not key.startswith(('ZEROTH_', 'HERDR_'))
                 and not key.endswith('API_KEY')
                 and key not in {'OLLAMA_HOST', 'NO_COLOR', 'DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY'}}

    def tmux(*parts):
        proc = subprocess.run(['tmux', '-S', sock, '-f', '/dev/null', *map(str, parts)],
                              capture_output=True, text=True, env=inherited)
        if proc.returncode:
            raise RuntimeError(proc.stderr)
        return proc.stdout

    def pane():
        return tmux('capture-pane', '-t', 'memory', '-p', '-S', '-10000')

    def wait_for(check, timeout=120, interval=.05):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check():
                return
            time.sleep(interval)
        raise RuntimeError('timed out\n' + pane())

    def summary_count():
        count = 0
        for rollout in (root / 'sessions').rglob('*.jsonl'):
            for line in rollout.read_text().splitlines():
                try:
                    count += json.loads(line).get('type') == 'summary'
                except ValueError:
                    pass
        return count

    readings = []
    timings_ms = {}

    def sample(stage):
        reading = {'stage': stage}
        reading.update(read_memory(pid))
        readings.append(reading)
        print(json.dumps(reading), flush=True)

    try:
        argv = ['env', *[f'{key}={val}' for key, val in overrides.items()], str(binary)]
        tmux('new-session', '-d', '-s', 'memory', '-x', 120, '-y', 40, '-c', root / 'project', 'exec ' + shlex.join(argv))
        pid = int(tmux('display-message', '-p', '-t', 'memory', '#{pane_pid}').strip())
        wait_for(lambda: '❯' in pane(), 20)
        time.sleep(.3)
        sample('startup')

        # 每一轮：发送提示、等生成完毕、核对落盘内容与 fixture 一致
        for turn in range(1, args.turns + 1):
            prompt = f'Make a taskmanager like todoist. Revision {turn}.'
            tmux('send-keys', '-t', 'memory', '-l', prompt)
            wait_for(lambda: prompt in pane())
            time.sleep(.2)
            tmux('send-keys', '-t', 'memory', 'Enter')
            wait_for(lambda: summary_count() >= turn)
            time.sleep(.5)
            for path, expected in render_files(args.lines, turn):
                actual = (root / 'project' / path).read_text()
                if actual != expected:
                    raise RuntimeError(f'generated file differs from fixture: {path}')
            sample(f'turn_{turn}')

        # transcript 浮层打开耗时
        opened_at = time.monotonic()
        tmux('send-keys', '-t', 'memory', 'C-o')
        wait_for(lambda: 'T R A N S C R I P T' in pane(), interval=.005)
        timings_ms['transcript_open'] = round((time.monotonic() - opened_at) * 1000, 1)
        time.sleep(.3)
        sample('transcript_open')

        # 关掉 transcript，再打开上下文浮层
        tmux('send-keys', '-t', 'memory', 'C-o')
        tmux('send-keys', '-t', 'memory', 'C-d')
        time.sleep(.5)
        sample('context_open')
        tmux('send-keys', '-t', 'memory', 'C-d')

        # 两种窗口尺寸各采一次
        tmux('resize-window', '-t', 'memory', '-x', 90, '-y', 30)
        time.sleep(.7)
        sample('resize_90')
        tmux('resize-window', '-t', 'memory', '-x', 120, '-y', 40)
        time.sleep(.7)
        sample('resize_120')

        # 清空会话后内存应当回落
        tmux('send-keys', '-t', 'memory', '-l', '/clear')
        wait_for(lambda: '/clear' in pane())
        time.sleep(.2)
        tmux('send-keys', '-t', 'memory', 'Enter')
        wait_for(lambda: 'Task manager generation' not in pane())
        time.sleep(.7)
        sample('clear')

        if ChatStub.sessions != args.turns:
            raise RuntimeError(f'expected {args.turns} generation requests, got {ChatStub.sessions}')

        digest = hashlib.sha256()
        with binary.open('rb') as executable:
            for chunk in iter(lambda: executable.read(65536), b''):
                digest.update(chunk)
        result = {
            'binary': str(binary),
            'binary_sha256': digest.hexdigest(),
            'lines': args.lines,
            'turns': args.turns,
            'workload': 'offline streamed TSX/CSS/JSON writes; generated code is not executed',
            'files': [{'path': p, 'bytes': len(c.encode())} for p, c in render_files(args.lines, 1)],
            'readings': readings,
            'timings_ms': timings_ms,
            'requests': requests,
        }
        print(json.dumps({'timings_ms': timings_ms}), flush=True)
        if args.output:
            args.output.write_text(json.dumps(result, indent=2) + '\n')
    finally:
        subprocess.run(['tmux', '-S', sock, '-f', '/dev/null', 'kill-server'], capture_output=True, env=inherited)
        server.shutdown()
        server.server_close()
        if args.keep:
            (root / 'requests.json').write_text(json.dumps(requests, indent=2) + '\n')
            print(f'kept {root}', flush=True)
        else:
            shutil.rmtree(root)

if __name__ == '__main__':
    main()
