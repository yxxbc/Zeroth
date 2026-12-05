// 将公式与图表分开打包，避免纯文本路径加载渲染引擎。
import { build } from 'esbuild';
import { cp, mkdir } from 'node:fs/promises';
import { join } from 'node:path';

const output = '../Generated/RichRuntime';
await mkdir(output, { recursive: true });
await cp('renderer.html', join(output, 'renderer.html'));
await cp('node_modules/katex/dist/katex.min.css', join(output, 'katex.min.css'));
await cp('node_modules/katex/dist/fonts', join(output, 'fonts'), { recursive: true });
for (const entry of ['math', 'diagram']) {
  await build({
    entryPoints: [`${entry}.js`],
    bundle: true,
    minify: true,
    legalComments: 'external',
    format: 'iife',
    outfile: join(output, `${entry}.js`),
    target: 'safari18'
  });
}
