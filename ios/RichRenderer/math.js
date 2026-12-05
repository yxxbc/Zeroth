// 使用 KaTeX 排版公式，保留原生正文路径不变。
import katex from 'katex';

globalThis.zerothMath = (source, displayMode, size, ink) => {
  const box = document.getElementById('result');
  box.style.fontSize = `${size}px`;
  box.style.color = ink;
  katex.render(source, box, { displayMode, trust: false, maxExpand: 100, maxSize: 24 });
};
