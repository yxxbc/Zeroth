// 使用隔离的本地渲染器生成图表，忽略图表自带的配置入口。
import mermaid from 'mermaid';

globalThis.zerothDiagram = async (source, dark, width) => {
  const box = document.getElementById('result');
  box.style.maxWidth = `${width}px`;
  const text = source.replace(/^\s*---[ \t]*\r?\n[\s\S]*?^---[ \t]*$/m, '').replace(/%%\{[\s\S]*?\}%%/g, '');
  mermaid.initialize({
    startOnLoad: false, securityLevel: 'strict', htmlLabels: false,
    theme: dark ? 'dark' : 'neutral', maxTextSize: 24576, maxEdges: 220,
    suppressErrorRendering: true
  });
  const result = await mermaid.render('zeroth-graph', text);
  box.innerHTML = result.svg;
};
