/* Zeroth — the page's behaviour. One subject, several lenses: the hero
   strip, the measure plate and the record plate each render one set of
   facts through more than one encoding, and the lens control is the same
   component in all three. No inline styles or scripts: every dynamic value
   goes through the CSSOM or a data-* attribute. */

(() => {
  'use strict';

  const DATA = window.ZEROTH_DATA;
  const doc = document;
  const root = doc.documentElement;
  if (!DATA) return;
  const L = () => (window.ZEROTH_I18N && window.ZEROTH_I18N[root.dataset.lang === 'en' ? 'en' : 'zh']) || {};

  const $ = (sel, el = doc) => el.querySelector(sel);
  const $$ = (sel, el = doc) => Array.from(el.querySelectorAll(sel));
  const TAU = Math.PI * 2;
  const clamp = (v, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));
  const lerp = (a, b, t) => a + (b - a) * t;

  /* A DOM builder: attributes, custom properties and children, no innerHTML
     anywhere, so nothing on this page can be injected through a string. */
  const h = (tag, attrs, ...kids) => {
    const node = doc.createElement(tag);
    for (const [key, value] of Object.entries(attrs || {})) {
      if (value === null || value === undefined || value === false) continue;
      if (key === 'class') node.className = value;
      else if (key === 'text') node.textContent = value;
      else if (key.startsWith('--')) node.style.setProperty(key, String(value));
      else node.setAttribute(key, value === true ? '' : String(value));
    }
    for (const kid of kids.flat()) {
      if (kid === null || kid === undefined || kid === false) continue;
      node.append(kid instanceof Node ? kid : doc.createTextNode(String(kid)));
    }
    return node;
  };

  const SVG_NS = 'http://www.w3.org/2000/svg';
  const s = (tag, attrs, ...kids) => {
    const node = doc.createElementNS(SVG_NS, tag);
    for (const [key, value] of Object.entries(attrs || {})) {
      if (value === null || value === undefined || value === false) continue;
      node.setAttribute(key, String(value));
    }
    for (const kid of kids.flat()) {
      if (kid === null || kid === undefined || kid === false) continue;
      node.append(kid instanceof Node ? kid : doc.createTextNode(String(kid)));
    }
    return node;
  };

  const hexToRgb = (value) => {
    const text = value.trim();
    if (text.startsWith('#')) {
      const clean = text.slice(1);
      const full = clean.length === 3 ? clean.replace(/./g, '$&$&') : clean;
      const n = parseInt(full, 16);
      return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
    }
    /* Registered custom properties compute to `rgb(…)`, not to the hex the
       theme table is written in. */
    const nums = text.match(/[\d.]+/g);
    if (nums && nums.length >= 3) return nums.slice(0, 3).map((n) => Math.round(Number(n)));
    return [255, 255, 255];
  };
  const rgba = (c, a) => `rgba(${c[0] | 0},${c[1] | 0},${c[2] | 0},${clamp(a).toFixed(3)})`;

  /* ── motion ──────────────────────────────────────────────────────── */

  const motionQuery = matchMedia('(prefers-reduced-motion: reduce)');
  const still = () => root.dataset.motion === 'reduce';

  const setMotion = (mode) => {
    root.dataset.motion = mode;
    const toggle = $('[data-motion-toggle]');
    if (toggle) toggle.setAttribute('aria-pressed', String(mode === 'reduce'));
  };
  setMotion(motionQuery.matches ? 'reduce' : 'auto');
  motionQuery.addEventListener('change', (event) => setMotion(event.matches ? 'reduce' : 'auto'));

  const motionToggle = $('[data-motion-toggle]');
  if (motionToggle) {
    motionToggle.addEventListener('click', () => {
      setMotion(still() ? 'full' : 'reduce');
      doc.dispatchEvent(new CustomEvent('zeroth:motion'));
    });
  }

  const motionListeners = [];
  const onMotion = (fn) => motionListeners.push(fn);
  doc.addEventListener('zeroth:motion', () => motionListeners.forEach((fn) => fn()));

  /* ── split type ──────────────────────────────────────────────────── */

  /* Split type: every glyph becomes its own beat. Nested elements survive,
     so a title can carry an italic word; the heading keeps its text for
     assistive tech through aria-label. */
  const split = (node) => {
    if (!node.dataset.zhText) node.dataset.zhText = node.textContent;
    if (!node.dataset.zhEm) {
      const em = $('em', node);
      if (em) node.dataset.zhEm = em.textContent;
    }
    const kids = Array.from(node.childNodes);
    node.setAttribute('aria-label', node.textContent.replace(/\s+/g, ' ').trim());
    node.textContent = '';
    let i = 0;
    const run = (text, into) => {
      Array.from(text).forEach((chr) => {
        if (chr === '\n' || chr === '\t' || chr === '\r') return;
        const span = h('span', { class: 'ch', 'aria-hidden': 'true', '--i': i });
        span.textContent = chr === ' ' ? '\u00a0' : chr;
        into.append(span);
        i += 1;
      });
    };
    kids.forEach((kid) => {
      if (kid.nodeType === Node.TEXT_NODE) run(kid.textContent, node);
      else if (kid.nodeType === Node.ELEMENT_NODE) {
        const el = kid.cloneNode(false);
        run(kid.textContent, el);
        node.append(el);
      }
    });
    /* Kinsoku: a closing mark may not open a line, an opening mark may not
       end one. Each glyph is its own inline-block, so without this the
       browser would happily break before a comma. */
    const closing = '，。、；：？！）」』】》〉…';
    const opening = '（「『【《〈';
    const spans = $$('.ch', node);
    spans.forEach((span, k) => {
      const text = span.textContent;
      if (closing.includes(text) && k > 0) {
        spans[k - 1].textContent += text;
        span.remove();
      } else if (opening.includes(text) && k + 1 < spans.length) {
        span.textContent += spans[k + 1].textContent;
        spans[k + 1].remove();
      }
    });
  };
  $$('[data-split]').forEach(split);

  /* ── plates, HUD ─────────────────────────────────────────────────── */

  const plates = $$('.plate');
  const ticks = $$('.ticks button');
  const counter = $('[data-counter]');
  const counterName = $('[data-counter-name]');
  const hud = $('.hud');
  const hudProgress = $('.hud-progress');
  const heroFrames = $('[data-frames]');
  let scrollSpin = 0;

  const setActivePlate = (plate) => {
    const id = `#${plate.id}`;
    plates.forEach((p) => {
      p.dataset.active = String(p === plate);
    });
    ticks.forEach((tick) => {
      if (tick.dataset.goto === id) tick.setAttribute('aria-current', 'true');
      else tick.removeAttribute('aria-current');
    });
    if (counter) {
      counter.textContent = plate.dataset.plate;
      counter.classList.remove('is-roll');
      void counter.offsetWidth;
      counter.classList.add('is-roll');
    }
    if (counterName) counterName.textContent = plate.dataset.name;
  };

  let activePlate = plates[0];
  const syncPlate = () => {
    const mid = window.innerHeight * 0.45;
    let best = plates[0];
    const vh = Math.max(1, window.innerHeight);
    for (const plate of plates) {
      const rect = plate.getBoundingClientRect();
      if (rect.top <= mid) best = plate;
      if (rect.bottom > -vh * 0.2 && rect.top < vh * 1.2) {
        const offset = (rect.top + Math.min(rect.height, vh) * 0.25 - vh * 0.5) / vh;
        plate.style.setProperty('--plate-p', clamp(offset, -1, 1).toFixed(3));
      }
    }
    if (best !== activePlate) {
      activePlate = best;
      setActivePlate(best);
    }
    if (hud) hud.dataset.scrolled = String(window.scrollY > 8);
    const total = Math.max(1, doc.documentElement.scrollHeight - window.innerHeight);
    if (hudProgress) hudProgress.style.setProperty('--p', clamp(window.scrollY / total).toFixed(4));
    /* Scroll-linked hero: leaving the plate turns the ball, and the strip
       gives way to the plates below it. */
    const p = clamp(window.scrollY / Math.max(1, window.innerHeight));
    scrollSpin = p * 2.4;
    if (heroFrames && !still()) heroFrames.style.opacity = clamp(1 - p * 1.4).toFixed(3);
  };

  let scrollQueued = false;
  window.addEventListener(
    'scroll',
    () => {
      if (scrollQueued) return;
      scrollQueued = true;
      requestAnimationFrame(() => {
        scrollQueued = false;
        syncPlate();
      });
    },
    { passive: true }
  );
  syncPlate();

  /* ── the lens control ────────────────────────────────────────────── */

  const lensGroups = $$('[data-lens-group]').map((group) => {
    const buttons = $$('button', group);
    const detent = $('.lens-detent', group);
    const listeners = [];
    const current = () => buttons.find((b) => b.getAttribute('aria-checked') === 'true') || buttons[0];

    const place = () => {
      if (!detent) return;
      const on = current();
      const gb = group.getBoundingClientRect();
      const b = on.getBoundingClientRect();
      const style = getComputedStyle(group);
      const borderX = parseFloat(style.borderLeftWidth) || 0;
      const borderY = parseFloat(style.borderTopWidth) || 0;
      detent.style.setProperty('--w', `${b.width}px`);
      detent.style.setProperty('--h', `${b.height}px`);
      detent.style.setProperty('--x', `${b.left - gb.left - borderX}px`);
      detent.style.setProperty('--y', `${b.top - gb.top - borderY}px`);
    };

    const select = (value, notify = true) => {
      buttons.forEach((b) => {
        const on = b.dataset.lens === value || b.dataset.scale === value;
        b.setAttribute('aria-checked', String(on));
        b.tabIndex = on ? 0 : -1;
      });
      place();
      if (notify) listeners.forEach((fn) => fn(value));
    };

    buttons.forEach((button) => {
      button.addEventListener('click', () => {
        if (button.disabled) return;
        select(button.dataset.lens || button.dataset.scale);
      });
      button.addEventListener('keydown', (event) => {
        const step = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : 0;
        if (!step) return;
        event.preventDefault();
        const usable = buttons.filter((b) => !b.disabled);
        const i = usable.indexOf(current());
        const next = usable[(i + step + usable.length) % usable.length];
        next.focus();
        select(next.dataset.lens || next.dataset.scale);
      });
    });

    select(current().dataset.lens || current().dataset.scale, false);
    window.addEventListener('resize', place);
    if (doc.fonts && doc.fonts.ready) doc.fonts.ready.then(place);

    return {
      group,
      buttons,
      select,
      place,
      on: (fn) => listeners.push(fn),
      value: () => current().dataset.lens || current().dataset.scale,
      setOff: (off) => {
        group.dataset.off = String(off);
        buttons.forEach((b) => {
          b.disabled = off;
        });
      },
    };
  });

  const lensByName = (name) => lensGroups.find((l) => l.group.dataset.lensGroup === name);

  /* A view swap: the incoming blocks arrive in order rather than at once. */
  const swapIn = (view) => {
    if (!view) return;
    let i = 0;
    Array.from(view.children).forEach((child) => {
      const kids = getComputedStyle(child).display === 'contents' ? Array.from(child.children) : [child];
      kids.forEach((kid) => kid.style.setProperty('--i', Math.min(i, 8)));
      i += 1;
    });
    view.classList.remove('is-swap');
    void view.offsetWidth;
    view.classList.add('is-swap');
  };

  const showView = (stage, name) => {
    const views = $$('.view', stage);
    const next = views.find((v) => v.dataset.view === name);
    views.forEach((v) => {
      v.hidden = v !== next;
    });
    swapIn(next);
    return next;
  };

  /* ── 00 序: one sphere, four lenses ──────────────────────────────── */

  const strip = $('[data-frames]');
  const thetaOut = $('[data-theta]');
  const frames = $$('.frame', strip).map((node) => {
    const canvas = $('canvas', node);
    return { node, canvas, ctx: canvas.getContext('2d'), kind: node.dataset.frame, w: 0, h: 0, dpr: 1 };
  });

  const RAMP = ' .:-=+*#%@';
  const pointer = { x: 0, y: 0, tx: 0, ty: 0 };
  let tones = { fg: [242, 241, 236], dim: [109, 108, 104], accent: [95, 224, 240] };

  const readPalette = () => {
    const cs = getComputedStyle(root);
    const pick = (name, fallback) => hexToRgb(cs.getPropertyValue(name).trim() || fallback);
    tones = {
      fg: pick('--fg', '#f2f1ec'),
      bg: pick('--bg', '#0a0a0d'),
      deep: pick('--deep', '#060608'),
      dim: pick('--dim', '#6d6c68'),
      accent: pick('--accent', '#5fe0f0'),
    };
  };

  /* Ink for a heat cell: whichever of the two page colours wins on contrast
     against that cell's fill. The fill is the accent mixed into the deep
     ground, so the crossover moves with the theme. */
  const luminance = ([r, g, b]) => {
    const lin = (c) => {
      const s = c / 255;
      return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    };
    return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
  };
  const contrast = (a, b) => {
    const la = luminance(a);
    const lb = luminance(b);
    return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
  };
  const inkFor = (p) => {
    const fill = [0, 1, 2].map((k) => tones.deep[k] + (tones.accent[k] - tones.deep[k]) * p * 0.82);
    return contrast(fill, tones.bg) >= contrast(fill, tones.fg) ? 'dark' : 'light';
  };
  const reink = () => {
    $$('.heat-cell').forEach((cell) => {
      const raw = cell.style.getPropertyValue('--v');
      const p = Number(raw);
      if (raw !== '' && Number.isFinite(p)) cell.dataset.ink = inkFor(p);
    });
  };

  const sizeFrames = () => {
    frames.forEach((f) => {
      const rect = f.node.getBoundingClientRect();
      f.dpr = Math.min(window.devicePixelRatio || 1, 2);
      f.w = Math.max(1, Math.round(rect.width));
      f.h = Math.max(1, Math.round(rect.height));
      f.canvas.width = Math.round(f.w * f.dpr);
      f.canvas.height = Math.round(f.h * f.dpr);
    });
  };

  const lightFor = () => {
    const lx = -0.45 + pointer.x * 0.35;
    const ly = 0.5 - pointer.y * 0.3;
    const lz = 0.66;
    const n = Math.hypot(lx, ly, lz);
    return [lx / n, ly / n, lz / n];
  };

  const drawBody = (ctx, cx, cy, R, L, tint) => {
    /* A lit volume under the marks: the eye reads the ball before it reads
       the encoding, so the four frames stay comparable at a glance. */
    const body = ctx.createRadialGradient(
      cx + L[0] * R * 0.5,
      cy - L[1] * R * 0.5,
      R * 0.08,
      cx,
      cy,
      R,
    );
    body.addColorStop(0, rgba(tint, 0.13));
    body.addColorStop(0.55, rgba(tint, 0.06));
    body.addColorStop(1, rgba(tint, 0.02));
    ctx.fillStyle = body;
    ctx.beginPath();
    ctx.arc(cx, cy, R, 0, TAU);
    ctx.fill();
  };

  const drawWire = (ctx, cx, cy, R, spin, tilt, tint) => {
    const cs = Math.cos(spin);
    const sn = Math.sin(spin);
    const ct = Math.cos(tilt);
    const st = Math.sin(tilt);
    const project = (lat, lon) => {
      const cl = Math.cos(lat);
      const ox = cl * Math.cos(lon);
      const oy = Math.sin(lat);
      const oz = cl * Math.sin(lon);
      const wx = ox * cs + oz * sn;
      const wz = -ox * sn + oz * cs;
      const vy = oy * ct - wz * st;
      const vz = oy * st + wz * ct;
      return [cx + wx * R, cy - vy * R, vz];
    };
    const stroke = (pts) => {
      for (const pass of [0, 1]) {
        ctx.beginPath();
        let open = false;
        pts.forEach(([x, y, z]) => {
          if ((pass === 1) === z > 0) {
            if (open) ctx.lineTo(x, y);
            else {
              ctx.moveTo(x, y);
              open = true;
            }
          } else open = false;
        });
        ctx.strokeStyle = rgba(tint, pass ? 0.92 : 0.3);
        ctx.lineWidth = pass ? 1.1 : 1;
        ctx.stroke();
      }
    };
    ctx.strokeStyle = rgba(tint, 0.5);
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(cx, cy, R, 0, TAU);
    ctx.stroke();

    [-60, -30, 0, 30, 60].forEach((deg) => {
      const pts = [];
      for (let i = 0; i <= 72; i += 1) pts.push(project((deg * Math.PI) / 180, (i / 72) * TAU));
      stroke(pts);
    });
    for (let k = 0; k < 6; k += 1) {
      const lon = (k / 6) * TAU;
      const pts = [];
      for (let i = 0; i <= 36; i += 1) pts.push(project(-Math.PI / 2 + (i / 36) * Math.PI, lon));
      stroke(pts);
    }
  };

  const drawFrame = (f, time) => {
    const { ctx, w, h, dpr, kind } = f;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const R = Math.min(w, h) * 0.44;
    const cx = w / 2;
    const cy = h / 2;
    const spin = time * 0.3 + pointer.x * 0.6 + scrollSpin;
    const tilt = 0.45 + pointer.y * 0.22;
    const focused = strip.dataset.focus && f.node.dataset.focus === 'true';
    const tint = focused ? tones.accent : tones.fg;

    const L = lightFor();
    drawBody(ctx, cx, cy, R, L, tint);

    if (kind === 'wire') {
      drawWire(ctx, cx, cy, R, spin, tilt, tint);
      return;
    }

    const cs = Math.cos(spin);
    const sn = Math.sin(spin);
    const ct = Math.cos(tilt);
    const st = Math.sin(tilt);

    /* The limb, so the silhouette reads even where the surface is dark. */
    ctx.strokeStyle = rgba(tint, 0.42);
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(cx, cy, R, 0, TAU);
    ctx.stroke();

    const project3D = (ox, oy, oz) => {
      const wx = ox * cs + oz * sn;
      const wz = -ox * sn + oz * cs;
      const vy = oy * ct - wz * st;
      const vz = oy * st + wz * ct;
      return [cx + wx * R, cy - vy * R, wx, vy, vz];
    };

    if (kind === 'dots') {
      const total = 220;
      const golden = Math.PI * (3 - Math.sqrt(5));
      for (let i = 0; i < total; i += 1) {
        const oy = 1 - (i / (total - 1)) * 2;
        const rLat = Math.sqrt(Math.max(0, 1 - oy * oy));
        const lon = golden * i;
        const ox = Math.cos(lon) * rLat;
        const oz = Math.sin(lon) * rLat;
        const [px, py, nx, ny, vz] = project3D(ox, oy, oz);
        const front = vz > 0;
        const lit = clamp(0.5 + 0.5 * (nx * L[0] + ny * L[1] + vz * L[2]));
        const r = front ? lerp(1.0, 2.7, lit * (0.45 + 0.55 * vz)) : 0.85;
        const alpha = front ? 0.35 + 0.65 * lit * (0.4 + 0.6 * vz) : 0.14;
        ctx.fillStyle = rgba(tint, alpha);
        ctx.beginPath();
        ctx.arc(px, py, r, 0, TAU);
        ctx.fill();
      }
      return;
    }

    if (kind === 'hatch') {
      const lats = [-75, -60, -45, -30, -15, 0, 15, 30, 45, 60, 75];
      lats.forEach((deg) => {
        const lat = (deg * Math.PI) / 180;
        const cl = Math.cos(lat);
        const oy = Math.sin(lat);
        const segs = Math.max(12, Math.round(36 * cl));
        for (let k = 0; k < segs; k += 1) {
          const a0 = (k / segs) * TAU;
          const a1 = ((k + 0.62) / segs) * TAU;
          const [x0, y0, nx0, ny0, z0] = project3D(cl * Math.cos(a0), oy, cl * Math.sin(a0));
          const [x1, y1, , , z1] = project3D(cl * Math.cos(a1), oy, cl * Math.sin(a1));
          const zm = (z0 + z1) * 0.5;
          const front = zm > 0;
          const lit = clamp(0.5 + 0.5 * (nx0 * L[0] + ny0 * L[1] + zm * L[2]));
          ctx.strokeStyle = rgba(tint, front ? 0.25 + 0.72 * lit : 0.14);
          ctx.lineWidth = front ? lerp(0.85, 1.8, lit) : 0.75;
          ctx.beginPath();
          ctx.moveTo(x0, y0);
          ctx.lineTo(x1, y1);
          ctx.stroke();
        }
      });
      return;
    }

    const cw = clamp(Math.round(w / 30), 6, 10);
    const chh = Math.round(cw * 1.25);
    const cols = Math.max(1, Math.floor(w / cw));
    const rows = Math.max(1, Math.floor(h / chh));
    const ox = (w - cols * cw) / 2;
    const oy = (h - rows * chh) / 2;

    ctx.font = `600 ${Math.round(cw * 1.05)}px "JetBrains Mono", ui-monospace, Menlo, monospace`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';

    for (let j = 0; j < rows; j += 1) {
      for (let i = 0; i < cols; i += 1) {
        const px = ox + (i + 0.5) * cw;
        const py = oy + (j + 0.5) * chh;
        const nx = (px - cx) / R;
        const ny = (cy - py) / R;
        const d2 = nx * nx + ny * ny;
        if (d2 > 1) continue;
        const nz = Math.sqrt(1 - d2);
        const ndl = nx * L[0] + ny * L[1] + nz * L[2];
        const soft = Math.max(0, 0.5 + 0.5 * ndl);
        const spec = Math.pow(Math.max(0, 2 * ndl * nz - L[2]), 10);
        /* Object space, so the bands turn with the ball instead of sitting
           on the screen like a decal. */
        const v1y = ny * ct + nz * st;
        const v1z = -ny * st + nz * ct;
        const oxx = nx * cs - v1z * sn;
        const ozz = nx * sn + v1z * cs;
        const lonBand = 0.5 + 0.5 * Math.cos(Math.atan2(ozz, oxx) * 6);
        const latBand = 0.5 + 0.5 * Math.cos(Math.asin(clamp(v1y, -1, 1)) * 6);
        const b = clamp((0.06 + 0.78 * soft * soft + 0.25 * spec) * (0.68 + 0.2 * lonBand + 0.12 * latBand) * Math.pow(nz, 0.35));

        const index = Math.max(1, Math.min(RAMP.length - 1, Math.floor(b * RAMP.length)));
        ctx.fillStyle = rgba(tint, 0.24 + 0.76 * b);
        ctx.fillText(RAMP[index], px, py);
      }
    }
  };

  const drawStrip = (time) => {
    frames.forEach((f) => drawFrame(f, time));
    if (thetaOut) {
      const deg = Math.round((((time * 0.3 + pointer.x * 0.6 + scrollSpin) * 180) / Math.PI) % 360);
      thetaOut.textContent = `θ = ${String((deg + 360) % 360).padStart(3, '0')}°`;
    }
  };

  let stripVisible = true;
  const stripObserver = new IntersectionObserver(
    (entries) => {
      stripVisible = entries[0].isIntersecting;
    },
    { threshold: 0.01 }
  );
  stripObserver.observe(strip);

  frames.forEach((f) => {
    const on = () => {
      strip.dataset.focus = 'true';
      frames.forEach((other) => {
        other.node.dataset.focus = String(other === f);
      });
    };
    const off = () => {
      delete strip.dataset.focus;
      frames.forEach((other) => delete other.node.dataset.focus);
    };
    f.node.addEventListener('pointerenter', on);
    f.node.addEventListener('pointerleave', off);
    f.node.addEventListener('focus', on);
    f.node.addEventListener('blur', off);
  });

  window.addEventListener('pointermove', (event) => {
    pointer.tx = (event.clientX / window.innerWidth) * 2 - 1;
    pointer.ty = (event.clientY / window.innerHeight) * 2 - 1;
  }, { passive: true });

  const tickPointer = () => {
    pointer.x += (pointer.tx - pointer.x) * 0.06;
    pointer.y += (pointer.ty - pointer.y) * 0.06;
  };

  let lastTime = 0;
  const runStrip = (now) => {
    if (!still() && stripVisible && !doc.hidden) {
      const time = now / 1000;
      tickPointer();
      drawStrip(time);
      lastTime = time;
    }
    requestAnimationFrame(runStrip);
  };

  /* ── 01 量: the same table, four encodings ──────────────────────── */

  const bench = DATA.bench;
  const byId = new Map(bench.rows.map((row) => [row.id, row]));
  const metrics = bench.metrics;
  const metricById = new Map(metrics.map((m) => [m.id, m]));
  const ZEROTH = 'zeroth';

  const valueOf = (row, id) => (id === 'memory' ? row.memAfter : row[id]);
  const pairOf = (row, id) => (id === 'memory' ? [row.memIdle, row.memAfter] : [row[id]]);

  const fmt = (v, digits) =>
    v === null || v === undefined
      ? '—'
      : v.toLocaleString('en-US', { minimumFractionDigits: digits, maximumFractionDigits: digits });

  const fmtValue = (m, row) => {
    const [a, b] = pairOf(row, m.id);
    if (a === null || a === undefined) return '—';
    return m.pair ? `${fmt(a, m.digits)} → ${fmt(b, m.digits)}` : fmt(a, m.digits);
  };

  const ladderFloor = (v) => {
    const k = Math.floor(Math.log10(v) + 1e-9);
    const hit = [5, 2, 1].map((m) => m * 10 ** k).find((x) => x <= v);
    return hit === undefined ? 10 ** k : hit;
  };
  const ladderCeil = (v) => {
    const k = Math.floor(Math.log10(v) + 1e-9);
    const hit = [1, 2, 5].map((m) => m * 10 ** k).find((x) => x >= v);
    return hit === undefined ? 10 ** (k + 1) : hit;
  };

  /* Ticks are thinned so no two labels can touch: the two domain ends always
     survive, and a decade only joins them when it clears both by `gap` of the
     axis. The gap is in axis fractions, so it holds at any column width. */
  const thin = (ticks, place, gap) => {
    if (ticks.length <= 2) return ticks;
    const head = ticks[0];
    const tail = ticks[ticks.length - 1];
    const kept = [head];
    ticks.slice(1, -1).forEach((t) => {
      const p = place(t);
      if (p - place(kept[kept.length - 1]) >= gap && place(tail) - p >= gap) kept.push(t);
    });
    kept.push(tail);
    return kept;
  };

  /* A metric's axis. Log as soon as the values span one decade and no value
     is zero; a zero cannot sit on a log axis, so that column stays linear and
     says so in its header. The ends of the domain are always labelled, so a
     column never asks the reader to extrapolate. */
  const domainFor = (id, scale) => {
    const vals = [];
    bench.rows.forEach((row) => pairOf(row, id).forEach((v) => {
      if (v !== null && v !== undefined) vals.push(v);
    }));
    const min = Math.min(...vals);
    const max = Math.max(...vals);
    if (scale === 'log' && min > 0 && max / min >= 10) {
      const lo = ladderFloor(min);
      const hi = ladderCeil(max);
      const ticks = [lo, hi];
      for (let e = Math.ceil(Math.log10(lo) - 1e-9); 10 ** e <= hi * 1.0001; e += 1) {
        if (10 ** e >= lo * 0.999 && 10 ** e <= hi * 1.0001) ticks.push(10 ** e);
      }
      const sorted = Array.from(new Set(ticks)).sort((a, b) => a - b);
      const place = (t) => (Math.log10(t) - Math.log10(lo)) / (Math.log10(hi) - Math.log10(lo));
      return { log: true, lo, hi, ticks: thin(sorted, place, 0.22), min, max };
    }
    const hi = ladderCeil(max);
    return { log: false, lo: 0, hi, ticks: thin([0, hi / 2, hi], (t) => t / hi, 0.22), min, max };
  };

  const posOf = (v, d) =>
    d.log
      ? clamp((Math.log10(v) - Math.log10(d.lo)) / (Math.log10(d.hi) - Math.log10(d.lo)))
      : clamp((v - d.lo) / (d.hi - d.lo));

  const tickLabel = (v) => (v >= 10000 ? `${v / 1000}k` : String(v));

  const ranks = new Map(
    metrics.map((m) => {
      const vals = bench.rows
        .filter((row) => valueOf(row, m.id) !== null)
        .map((row) => ({ id: row.id, v: valueOf(row, m.id) }));
      const map = new Map();
      vals.forEach((entry) => {
        map.set(entry.id, { rank: vals.filter((x) => x.v < entry.v).length + 1, total: vals.length });
      });
      return [m.id, map];
    })
  );

  const state = {
    view: 'rank',
    scale: 'log',
    metric: 'ready',
    selected: ZEROTH,
    hover: null,
    sort: { col: null, dir: 1 },
  };

  const measureEl = $('[data-measure]');
  const stage = $('[data-stage]', measureEl);
  const detailEl = $('[data-detail]', measureEl);
  const scaleLens = lensByName('scale');
  const measureLens = lensByName('measure');

  const flyIn = (nodes) => {
    if (still() || !nodes.length) return;
    const targets = nodes.map((node) => ({
      node,
      p: node.style.getPropertyValue('--p'),
      q: node.style.getPropertyValue('--q'),
    }));
    targets.forEach(({ node }) => {
      node.style.setProperty('--p', 0);
      node.style.setProperty('--q', 0);
    });
    void measureEl.offsetWidth;
    requestAnimationFrame(() => {
      targets.forEach(({ node, p, q }) => {
        node.style.setProperty('--p', p);
        if (q) node.style.setProperty('--q', q);
      });
    });
  };

  const cellFor = (row, m, d) => {
    const cell = h('span', { class: 'cell' });
    const [a, b] = pairOf(row, m.id);
    if (a === null || a === undefined) {
      cell.dataset.empty = 'true';
      return cell;
    }
    cell.append(h('i', { class: 'rail' }));
    if (m.pair) {
      cell.append(
        h('i', { class: 'link', '--p': posOf(a, d), '--q': posOf(b, d) }),
        h('i', { class: 'mark mark--hollow', '--p': posOf(a, d) }),
        h('i', { class: 'mark', '--p': posOf(b, d) })
      );
    } else {
      cell.append(h('i', { class: 'mark', '--p': posOf(a, d) }));
    }
    return cell;
  };

  const buildSheet = () => {
    const domains = new Map(metrics.map((m) => [m.id, domainFor(m.id, state.scale)]));
    const head = h(
      'div',
      { class: 'sheet-head' },
      h('span', { class: 'sheet-corner', text: 'harness' }),
      metrics.map((m) => {
        const d = domains.get(m.id);
        return h(
          'div',
          { class: 'sheet-mhead' },
          h('b', { text: m.short }),
          h('span', { class: 'sheet-unit' }, m.unit, h('i', { text: d.log ? L().ui.log : L().ui.linear })),
          h(
            'div',
            { class: 'sheet-axis' },
            (d.ticks.length > 1 ? [d.ticks[0], d.ticks[d.ticks.length - 1]] : d.ticks).map((t) =>
              h('i', { text: tickLabel(t), '--p': posOf(t, d) })
            )
          )
        );
      })
    );
    const rows = bench.rows.map((row) =>
      h(
        'div',
        { class: 'sheet-row', 'data-id': row.id },
        h('button', { class: 'sheet-name', type: 'button', 'data-id': row.id, text: row.name }),
        metrics.map((m) => cellFor(row, m, domains.get(m.id)))
      )
    );
    const sheet = h('div', { class: 'sheet' }, head, rows);
    return { node: sheet, marks: $$('.mark, .link', sheet) };
  };

  const buildRank = () => {
    const m = metricById.get(state.metric);
    const d = domainFor(m.id, state.scale);
    const base = valueOf(byId.get(ZEROTH), m.id);
    const rows = bench.rows
      .filter((row) => valueOf(row, m.id) !== null)
      .sort((a, b) => valueOf(a, m.id) - valueOf(b, m.id));

    const picker = h(
      'div',
      { class: 'metric-picker', role: 'radiogroup', 'aria-label': L().ui.metricGroupLabel },
      metrics.map((metric) =>
        h('button', {
          type: 'button',
          role: 'radio',
          'aria-checked': String(metric.id === state.metric),
          'data-metric': metric.id,
          text: metric.short,
        })
      )
    );

    const list = h(
      'ol',
      { class: 'rank-list' },
      rows.map((row) => {
        const [a, b] = pairOf(row, m.id);
        const ratio = valueOf(row, m.id) / base;
        const track = h(
          'span',
          { class: 'rank-track' },
          h('i', { class: 'rail' }),
          h('i', { class: 'fill', '--p': posOf(b ?? a, d) })
        );
        if (m.pair) {
          track.append(
            h('i', { class: 'link', '--p': posOf(a, d), '--q': posOf(b, d) }),
            h('i', { class: 'mark mark--hollow', '--p': posOf(a, d) }),
            h('i', { class: 'mark', '--p': posOf(b, d) })
          );
        } else {
          track.append(h('i', { class: 'mark', '--p': posOf(a, d) }));
        }
        return h(
          'li',
          {},
          h(
            'button',
            { class: 'rank-row', type: 'button', 'data-id': row.id },
            h('span', { class: 'rank-no', text: String(ranks.get(m.id).get(row.id).rank).padStart(2, '0') }),
            h('span', { class: 'rank-name', text: row.name }),
            track,
            h('span', { class: 'rank-value', text: fmtValue(m, row) }),
            h('span', {
              class: 'rank-ratio',
              text: row.id === ZEROTH ? L().ui.baseline : `×${ratio >= 100 ? ratio.toFixed(0) : ratio >= 10 ? ratio.toFixed(1) : ratio.toFixed(2)}`,
            })
          )
        );
      })
    );

    const wrap = h('div', { class: 'rank' }, picker, list);
    return { node: wrap, marks: $$('.mark, .link, .fill', wrap) };
  };

  /* The two views that need a real width draw it from the stage, so one SVG
     unit is one CSS pixel and the type inside is the type outside. */
  const stageWidth = () => Math.max(300, Math.round(stage.clientWidth || 640));

  const buildField = () => {
    const W = stageWidth();
    const H = clamp(Math.round(W * 0.56), 300, 520);
    const ml = 52;
    const mr = 24;
    const mt = 26;
    const mb = 46;
    const dx = domainFor('ready', 'log');
    const dy = domainFor('memory', 'log');
    const x = (v) => ml + posOf(v, dx) * (W - ml - mr);
    const y = (v) => H - mb - posOf(v, dy) * (H - mt - mb);
    const maxInstall = Math.max(...bench.rows.map((row) => row.install));
    const radius = (v) => 4 + 17 * Math.sqrt(v / maxInstall);

    const rows = bench.rows.filter((row) => row.ready !== null && row.memAfter !== null);
    const svg = s('svg', {
      class: 'field',
      viewBox: `0 0 ${W} ${H}`,
      role: 'img',
      'aria-label': L().ui.scatterAria,
    });

    const grid = s('g', { class: 'grid' });
    dx.ticks.forEach((t) => grid.append(s('line', { x1: x(t), x2: x(t), y1: mt, y2: H - mb })));
    dy.ticks.forEach((t) => grid.append(s('line', { x1: ml, x2: W - mr, y1: y(t), y2: y(t) })));
    svg.append(grid);

    const axis = s('g', { class: 'axis' });
    axis.append(s('path', { d: `M${ml} ${mt} V${H - mb} H${W - mr}`, fill: 'none' }));
    dx.ticks.forEach((t) =>
      axis.append(s('text', { x: x(t), y: H - mb + 14, 'text-anchor': 'middle' }, tickLabel(t)))
    );
    dy.ticks.forEach((t) =>
      axis.append(s('text', { x: ml - 8, y: y(t) + 3, 'text-anchor': 'end' }, tickLabel(t)))
    );
    svg.append(axis);

    svg.append(
      s('text', { class: 'axlabel', x: W - mr, y: H - 12, 'text-anchor': 'end' }, L().ui.scatterX),
      s('text', { class: 'axlabel', x: ml, y: mt - 10 }, L().ui.scatterY)
    );

    const dots = rows.map((row) => ({
      row,
      r: radius(row.install),
      x: x(row.ready),
      y: y(row.memAfter),
    }));
    const boxes = [];
    const hits = (x0, y0, x1, y1) =>
      boxes.some((b) => x0 < b.x1 && b.x0 < x1 && y0 < b.y1 && b.y0 < y1) ||
      dots.some((d) => {
        const cx = clamp(d.x, x0, x1);
        const cy = clamp(d.y, y0, y1);
        return (d.x - cx) ** 2 + (d.y - cy) ** 2 < (d.r + 2) ** 2;
      });

    const marks = dots
      .slice()
      .sort((a, b) => a.y - b.y)
      .map(({ row, r, x: bx, y: by }, index) => {
        const width = row.name.length * 6.2;
        const anchors = [
          { side: 1, dx: r + 6 },
          { side: -1, dx: -r - 6 },
          { side: 1, dx: r + 6, dy: -11 },
          { side: -1, dx: -r - 6, dy: -11 },
          { side: 1, dx: r + 6, dy: 11 },
          { side: -1, dx: -r - 6, dy: 11 },
        ];
        let spot = null;
        for (const a of anchors) {
          const lx = bx + a.dx;
          const x0 = a.side > 0 ? lx : lx - width;
          const y0 = by + (a.dy || 0) - 6;
          if (x0 < 2 || x0 + width > W - 2) continue;
          if (hits(x0, y0, x0 + width, y0 + 12)) continue;
          spot = { lx, ly: by + (a.dy || 0) + 3, side: a.side, box: { x0, y0, x1: x0 + width, y1: y0 + 12 } };
          break;
        }
        if (!spot) {
          const lx = bx + r + 6;
          spot = { lx, ly: by + 3, side: 1, box: { x0: lx, y0: by - 3, x1: lx + width, y1: by + 9 } };
        }
        boxes.push(spot.box);
        const bubble = s('circle', {
          class: 'bubble',
          cx: bx,
          cy: by,
          r,
          'data-id': row.id,
          tabindex: 0,
          role: 'button',
          'aria-label': L().ui.scatterDotAria(row.name, fmt(row.ready, 1), fmt(row.memAfter, 1), fmt(row.install, 2)),
        });
        bubble.style.setProperty('--i', index);
        return {
          row,
          bubble,
          label: s(
            'text',
            { class: 'label', x: spot.lx, y: spot.ly, 'text-anchor': spot.side > 0 ? 'start' : 'end', 'data-id': row.id },
            row.name
          ),
        };
      });

    marks.forEach(({ bubble, label }) => svg.append(bubble, label));
    return { node: svg, marks: [] };
  };

  /* Parallel coordinates: five vertical axes, one per metric, each with its
     own domain, and one polyline per harness. A harness is a shape, not a
     number — the eye reads the profile across all five at once. */
  const buildParallel = () => {
    const W = stageWidth();
    const H = clamp(Math.round(W * 0.5), 300, 460);
    const ml = 46;
    const mr = 46;
    const mt = 44;
    const mb = 20;
    const step = (W - ml - mr) / (metrics.length - 1);
    const domains = metrics.map((m) => domainFor(m.id, state.scale));
    const yOf = (v, d) => H - mb - posOf(v, d) * (H - mt - mb);

    const svg = s('svg', {
      class: 'par',
      viewBox: `0 0 ${W} ${H}`,
      role: 'img',
      'aria-label': L().ui.parallelAria,
    });

    const axes = s('g', { class: 'par-axes' });
    metrics.forEach((m, i) => {
      const d = domains[i];
      const x = ml + i * step;
      axes.append(s('line', { class: 'par-axis', x1: x, x2: x, y1: mt, y2: H - mb }));
      d.ticks.forEach((t) => {
        axes.append(
          s('line', { class: 'par-tick', x1: x - 3, x2: x + 3, y1: yOf(t, d), y2: yOf(t, d) }),
          s('text', { class: 'par-ticklabel', x: x - 7, y: yOf(t, d) + 3, 'text-anchor': 'end' }, tickLabel(t))
        );
      });
      axes.append(
        s('text', { class: 'par-name', x, y: mt - 22, 'text-anchor': 'middle' }, m.short),
        s('text', { class: 'par-unit', x, y: mt - 10, 'text-anchor': 'middle' }, m.pair ? `${m.unit} · ${L().ui.afterTurn}` : m.unit)
      );
    });
    svg.append(axes);

    const lines = s('g', { class: 'par-lines' });
    const paths = [];
    bench.rows.forEach((row, ri) => {
      let d = '';
      let open = false;
      metrics.forEach((m, i) => {
        const v = valueOf(row, m.id);
        if (v === null || v === undefined) {
          open = false;
          return;
        }
        const x = ml + i * step;
        d += `${open ? 'L' : 'M'}${x.toFixed(1)} ${yOf(v, domains[i]).toFixed(1)} `;
        open = true;
      });
      if (!d) return;
      const path = s('path', {
        class: 'par-line',
        d,
        pathLength: 1,
        'data-id': row.id,
      });
      path.style.setProperty('--i', ri);
      paths.push(path);
      lines.append(path);
      metrics.forEach((m, i) => {
        const v = valueOf(row, m.id);
        if (v === null || v === undefined) return;
        lines.append(
          s('circle', {
            class: 'par-dot',
            cx: ml + i * step,
            cy: yOf(v, domains[i]),
            r: 2.5,
            'data-id': row.id,
          })
        );
      });
    });
    svg.append(lines);

    return { node: svg, marks: paths, draw: true };
  };

  /* Heatmap: the table as tone. A cell's colour is where its mark would sit
     on that metric's axis, so the sheet and the heatmap encode the same
     quantity the same way — only the channel changes. */
  const buildHeatmap = () => {
    const domains = new Map(metrics.map((m) => [m.id, domainFor(m.id, state.scale)]));
    const best = new Map(
      metrics.map((m) => {
        const vals = bench.rows.map((row) => valueOf(row, m.id)).filter((v) => v !== null);
        return [m.id, Math.min(...vals)];
      })
    );

    const head = h(
      'div',
      { class: 'heat-head' },
      h('span', { class: 'heat-corner', text: 'harness' }),
      metrics.map((m) =>
        h(
          'div',
          { class: 'heat-mhead' },
          h('b', { text: m.short }),
          h('span', { class: 'heat-unit' }, m.unit, m.pair ? h('i', { text: L().ui.afterTurn }) : null)
        )
      )
    );

    const rows = bench.rows.map((row, ri) =>
      h(
        'div',
        { class: 'heat-row', 'data-id': row.id },
        h('button', { class: 'heat-name', type: 'button', 'data-id': row.id, text: row.name }),
        metrics.map((m, ci) => {
          const v = valueOf(row, m.id);
          const cell = h('span', { class: 'heat-cell', '--i': ri + ci });
          if (v === null || v === undefined) {
            cell.dataset.empty = 'true';
            return cell;
          }
          const p = posOf(v, domains.get(m.id));
          cell.style.setProperty('--v', p.toFixed(4));
          cell.dataset.ink = inkFor(p);
          cell.dataset.best = String(v === best.get(m.id));
          cell.append(h('i', { text: fmt(v, m.digits) }));
          return cell;
        })
      )
    );

    const legend = h(
      'p',
      { class: 'heat-legend' },
      h('i', { class: 'heat-ramp' }),
      h('span', { text: L().ui.heatLegend })
    );

    const wrap = h('div', { class: 'heat' }, head, rows, legend);
    return { node: wrap, marks: [] };
  };

  const buildTable = () => {
    const columns = [
      { id: 'name', label: 'harness', unit: '' },
      ...metrics.map((m) => ({ id: m.id, label: m.name, unit: m.unit })),
    ];
    const sorted = bench.rows.slice();
    if (state.sort.col) {
      const m = metricById.get(state.sort.col);
      sorted.sort((a, b) => {
        const av = valueOf(a, m.id);
        const bv = valueOf(b, m.id);
        if (av === null) return 1;
        if (bv === null) return -1;
        return (av - bv) * state.sort.dir;
      });
    }

    const thead = h(
      'thead',
      {},
      h(
        'tr',
        {},
        columns.map((col) => {
          const sort = state.sort.col === col.id ? (state.sort.dir === 1 ? 'ascending' : 'descending') : 'none';
          const label = h('button', { type: 'button', 'data-sort': col.id }, col.label);
          return h(
            'th',
            { scope: 'col', 'aria-sort': sort },
            label,
            col.unit ? h('small', { text: col.unit }) : null
          );
        })
      )
    );

    const best = new Map(
      metrics.map((m) => {
        const vals = bench.rows.map((row) => valueOf(row, m.id)).filter((v) => v !== null);
        return [m.id, Math.min(...vals)];
      })
    );

    const tbody = h(
      'tbody',
      {},
      sorted.map((row) =>
        h(
          'tr',
          { 'data-id': row.id },
          h('th', { scope: 'row' }, h('button', { class: 'row-btn', type: 'button', 'data-id': row.id, text: row.name })),
          metrics.map((m) => {
            const v = valueOf(row, m.id);
            return h('td', {
              'data-best': String(v !== null && v === best.get(m.id)),
              'data-empty': String(v === null),
              text: fmtValue(m, row),
            });
          })
        )
      )
    );

    const table = h('table', { class: 'data' }, thead, tbody);
    return { node: h('div', { class: 'table-wrap' }, table), marks: [] };
  };

  const builders = {
    sheet: buildSheet,
    rank: buildRank,
    field: buildField,
    parallel: buildParallel,
    heat: buildHeatmap,
    table: buildTable,
  };

  const drawIn = (nodes) => {
    if (still() || !nodes.length) return;
    nodes.forEach((node) => node.style.setProperty('--draw', 1));
    void measureEl.getBoundingClientRect();
    requestAnimationFrame(() => {
      nodes.forEach((node) => node.style.setProperty('--draw', 0));
    });
  };

  const renderView = () => {
    const built = builders[state.view]();
    const view = $(`.view[data-view="${state.view}"]`, stage);
    view.replaceChildren(built.node);
    applySelection();
    flyIn(built.marks);
    if (built.draw) drawIn(built.marks);
  };

  const applySelection = () => {
    const active = state.hover || state.selected;
    $$('[data-id]', measureEl).forEach((node) => {
      const id = node.dataset.id;
      node.dataset.selected = String(id === state.selected);
      node.dataset.hover = String(id === state.hover);
      node.dataset.dimmed = String(Boolean(state.hover) && id !== state.hover && id !== state.selected);
    });
    renderDetail(active);
  };

  const renderDetail = (id) => {
    const row = byId.get(id);
    if (!row || !detailEl) return;
    const kids = [
      h('h3', { class: 'detail-name', text: row.name }),
      h('p', {
        class: 'detail-sub',
        text: `${row.id === state.selected ? L().ui.selectedState : L().ui.previewState} · ${L().ui.detailSubSuffix}`,
      }),
      h(
        'dl',
        { class: 'detail-list' },
        metrics.map((m) => {
          const rk = ranks.get(m.id).get(id);
          return h(
            'div',
            {},
            h('dt', { text: m.short }),
            h('dd', { text: `${fmtValue(m, row)}${valueOf(row, m.id) === null ? '' : ` ${m.unit}`}` }),
            h('dd', { class: 'rk', text: rk ? L().ui.rankFmt(rk.rank, rk.total) : L().ui.unmeasured })
          );
        })
      ),
    ];
    if (row.id === ZEROTH) kids.push(h('p', { class: 'detail-note', text: bench.zerothNote }));
    detailEl.replaceChildren(...kids);
  };

  const renderNotes = () => {
    const prev = bench.previous;
    const now = byId.get(ZEROTH);
    const delta = (a, b) => Math.round((1 - b / a) * 100);
    const prevEl = $('[data-prev]');
    if (prevEl) {
      const rows = [
        { id: 'install', a: prev.install, b: now.install },
        { id: 'stream', a: prev.stream, b: now.stream },
        { id: 'memory', a: prev.memIdle, b: now.memIdle },
      ];
      prevEl.replaceChildren(
        ...rows.map(({ id, a, b }) => {
          const m = metricById.get(id);
          return h(
            'div',
            {},
            h('dt', { text: m.short }),
            h('dd', { text: `${fmt(a, m.digits)} → ${fmt(b, m.digits)} ${m.unit}` }),
            h('dd', { class: 'rk', text: `−${delta(a, b)}%` })
          );
        })
      );
    }
    const noteEl = $('[data-zeroth-note]');
    if (noteEl) noteEl.textContent = bench.zerothNote;

    const findings = $('[data-findings]');
    if (findings) {
      findings.replaceChildren(
        ...bench.findings.map((item) => {
          const m = metricById.get(item.metric);
          const rk = ranks.get(m.id).get(ZEROTH);
          return h(
            'li',
            {},
            h('b', { text: m.short }),
            h('i', { class: 'rk', text: rk ? `${rk.rank}/${rk.total}` : '—' }),
            h('span', { text: item.text })
          );
        })
      );
    }
    const caveats = $('[data-caveats]');
    if (caveats) caveats.replaceChildren(...bench.caveats.map((text) => h('li', { text })));
  };

  const setMeasureView = (view) => {
    state.view = view;
    showView(stage, view);
    scaleLens.setOff(view === 'field');
    renderView();
  };

  const setMetric = (id) => {
    state.metric = id;
    if (state.view === 'rank') renderView();
  };

  measureLens.on((view) => setMeasureView(view));
  scaleLens.on((scale) => {
    state.scale = scale;
    renderView();
  });

  measureEl.addEventListener('pointerover', (event) => {
    const node = event.target.closest('[data-id]');
    if (!node || !measureEl.contains(node)) return;
    if (state.hover !== node.dataset.id) {
      state.hover = node.dataset.id;
      applySelection();
    }
  });
  measureEl.addEventListener('pointerleave', () => {
    if (state.hover) {
      state.hover = null;
      applySelection();
    }
  });
  measureEl.addEventListener('focusin', (event) => {
    const node = event.target.closest('[data-id]');
    if (node && state.hover !== node.dataset.id) {
      state.hover = node.dataset.id;
      applySelection();
    }
  });
  measureEl.addEventListener('focusout', () => {
    if (state.hover) {
      state.hover = null;
      applySelection();
    }
  });
  measureEl.addEventListener('click', (event) => {
    const metricButton = event.target.closest('[data-metric]');
    if (metricButton) {
      $$('[data-metric]', measureEl).forEach((b) => b.setAttribute('aria-checked', String(b === metricButton)));
      setMetric(metricButton.dataset.metric);
      return;
    }
    const sortButton = event.target.closest('[data-sort]');
    if (sortButton) {
      const col = sortButton.dataset.sort;
      state.sort = state.sort.col === col ? { col, dir: -state.sort.dir } : { col, dir: 1 };
      renderView();
      return;
    }
    const node = event.target.closest('[data-id]');
    if (node) {
      state.selected = node.dataset.id;
      applySelection();
    }
  });
  measureEl.addEventListener('keydown', (event) => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const node = event.target.closest('.bubble');
    if (!node) return;
    event.preventDefault();
    state.selected = node.dataset.id;
    applySelection();
  });

  renderNotes();
  setMeasureView('sheet');

  /* The two width-driven views redraw when the stage changes width. */
  let resizeTimer = 0;
  let lastStageWidth = stageWidth();
  window.addEventListener('resize', () => {
    window.clearTimeout(resizeTimer);
    resizeTimer = window.setTimeout(() => {
      const now = stageWidth();
      if (now === lastStageWidth) return;
      lastStageWidth = now;
      if (state.view === 'field' || state.view === 'parallel') renderView();
    }, 140);
  });

  /* ── 02 候: nine spinners ───────────────────────────────────────── */

  const spinnersEl = $('[data-spinners]');
  const DOTS = [
    [0x01, 0x02, 0x04, 0x40],
    [0x08, 0x10, 0x20, 0x80],
  ];
  const TRACK_CELLS = 8;
  const TRACK_COLS = TRACK_CELLS * 2;
  const TRACK_ROWS = 4;

  const pingPong = (ms, period) => {
    const p = Math.max(1, period);
    const m = ms % p;
    const toward = m * 2 <= p ? m : p - m;
    return (toward * 2) / p;
  };
  const hop = (ms, period) => {
    const p = Math.max(1, period);
    const m = ms % p;
    return (4 * m * (p - m)) / (p * p);
  };
  const track = (draw) => {
    const bits = new Array(TRACK_CELLS).fill(0);
    const lit = new Array(TRACK_CELLS).fill(false);
    const set = (col, row, on) => {
      if (col < 0 || col >= TRACK_COLS || row < 0 || row >= TRACK_ROWS) return;
      bits[col >> 1] |= DOTS[col & 1][row];
      if (on) lit[col >> 1] = true;
    };
    draw(set);
    return { glyphs: bits.map((value) => String.fromCodePoint(0x2800 + value)), lit };
  };
  const gravity = (ms) =>
    track((set) => {
      for (let col = 0; col < TRACK_COLS; col += 1) set(col, TRACK_ROWS - 1, false);
      const reach = TRACK_COLS - 2;
      const col = Math.floor(pingPong(ms, 2400) * reach);
      const lift = Math.round(hop(ms, 600) * 2);
      const bottom = TRACK_ROWS - 1 - Math.min(lift, TRACK_ROWS - 2);
      for (let dx = 0; dx < 2; dx += 1) {
        for (let dy = 0; dy < 2; dy += 1) set(col + dx, bottom - dy, true);
      }
    });
  const wave = (ms) =>
    track((set) => {
      const phase = ((pingPong(ms, 3400) * 3) % 1) * TAU;
      for (let col = 0; col < TRACK_COLS; col += 1) {
        const y = Math.sin((TAU * col) / 16 - phase);
        const row = Math.min(TRACK_ROWS - 1, Math.max(0, Math.round(((1 - y) / 2) * (TRACK_ROWS - 1))));
        set(col, row, true);
      }
    });

  const spinners = DATA.spinners.map((def, index) => {
    const glyph = h('span', { class: 'sp', 'aria-hidden': 'true' });
    const node = h(
      'li',
      {},
      glyph,
      h('span', { class: 'sp-name', text: def.name }),
      h('p', { class: 'sp-desc', text: def.desc })
    );
    spinnersEl.append(node);
    return { def, glyph, next: index * 40, frame: 0 };
  });

  const paintSpinner = (spinner, ms) => {
    const { def, glyph } = spinner;
    if (def.track) {
      const { glyphs, lit } = def.id === 'gravity' ? gravity(ms) : wave(ms);
      glyph.replaceChildren(
        ...glyphs.map((chr, i) => h('span', { class: lit[i] ? 'hi' : 'lo', text: chr }))
      );
      return;
    }
    if (def.id === 'pulse') {
      glyph.textContent = def.frames[0];
      const beat = (ms % def.ms) / def.ms;
      glyph.style.opacity = (0.22 + 0.78 * (0.5 + 0.5 * Math.cos(beat * TAU))).toFixed(3);
      return;
    }
    const frame = def.frames[spinner.frame % def.frames.length];
    if (def.id === 'comet') {
      glyph.replaceChildren(
        ...Array.from(frame).map((chr) =>
          h('span', { class: chr === '●' ? 'hi' : chr === '•' ? 'mid' : 'lo', text: chr })
        )
      );
    } else {
      glyph.textContent = frame;
    }
    spinner.frame += 1;
  };

  let spinnersVisible = false;
  new IntersectionObserver(
    (entries) => {
      spinnersVisible = entries[0].isIntersecting;
    },
    { threshold: 0.01 }
  ).observe(spinnersEl);

  const runSpinners = (now) => {
    if (!still() && spinnersVisible && !doc.hidden) {
      spinners.forEach((spinner) => {
        if (now < spinner.next) return;
        spinner.next = now + spinner.def.ms;
        paintSpinner(spinner, now);
      });
    }
    requestAnimationFrame(runSpinners);
  };
  spinners.forEach((spinner) => paintSpinner(spinner, 700));
  requestAnimationFrame(runSpinners);

  /* ── 03 记: one session, three encodings ────────────────────────── */

  const session = DATA.session;
  const recordStage = $('.record-stage');
  const recordLens = lensByName('record');

  const buildTerm = () => {
    const lines = session.events.map((event) => {
      if (event.id === 'ask') {
        return h(
          'p',
          { class: 'term-line term-prompt' },
          h('span', { class: 'term-who', text: L().ui.termYou }),
          h('span', { class: 'term-body', text: event.target })
        );
      }
      if (event.id === 'say') {
        return h(
          'p',
          { class: 'term-line' },
          h('span', { class: 'term-who', text: L().ui.termAgent }),
          h('span', { class: 'term-body', text: event.target })
        );
      }
      return h(
        'p',
        { class: 'term-line' },
        h('span', { class: 'term-who', text: L().ui.termTool }),
        h(
          'span',
          { class: 'term-body' },
          h('b', { text: `● ${event.kind}` }),
          h('em', { text: `(${event.target})` }),
          h('br'),
          h('em', { text: `⎿ ${event.result}` })
        )
      );
    });
    return h('div', { class: 'term' }, lines);
  };

  const buildLedger = () =>
    h(
      'table',
      { class: 'data ledger' },
      h(
        'thead',
        {},
        h(
          'tr',
          {},
          h('th', { scope: 'col', text: '#' }),
          h('th', { scope: 'col', text: L().ui.ledgerCols[0] }),
          h('th', { scope: 'col', text: L().ui.ledgerCols[1] }),
          h('th', { scope: 'col', text: L().ui.ledgerCols[2] })
        )
      ),
      h(
        'tbody',
        {},
        session.events.map((event, i) =>
          h(
            'tr',
            {},
            h('td', { class: 'no', text: String(i + 1).padStart(2, '0') }),
            h('td', { class: 'kind', text: event.kind }),
            h('td', { class: 'target', text: event.target }),
            h('td', { text: event.result })
          )
        )
      )
    );

  const buildDiff = () =>
    h(
      'div',
      { class: 'diff' },
      h(
        'div',
        { class: 'diff-head' },
        h('span', { class: 'path', text: session.diff.path }),
        h('span', { class: 'plus', text: `+${session.diff.plus}` }),
        h('span', { class: 'minus', text: `−${session.diff.minus}` })
      ),
      session.diff.lines.map((line) =>
        h(
          'div',
          { class: `diff-line${line.sign === '+' ? ' is-add' : line.sign === '-' ? ' is-del' : ''}` },
          h('span', { class: 'sign', text: line.sign }),
          h('span', { class: 'gutter', text: String(line.gutter) }),
          h('span', { text: line.text })
        )
      )
    );

  const recordViews = { term: buildTerm, ledger: buildLedger, diff: buildDiff };
  const renderRecord = () => {
    Object.entries(recordViews).forEach(([name, build]) => {
      $(`.view[data-view="${name}"]`, recordStage).replaceChildren(build());
    });
  };
  renderRecord();
  recordLens.on((view) => showView(recordStage, view));
  swapIn($('.view[data-view="term"]', recordStage));

  /* ── 04 控: the permission matrix ───────────────────────────────── */

  const gate = DATA.gate;
  const gateEl = $('[data-gate]');
  const matrixEl = $('[data-matrix]', gateEl);
  const modeCard = $('[data-mode-card]', gateEl);
  const askEl = $('[data-ask]', gateEl);
  let gateMode = 'auto';

  const buildMatrix = () => {
    const head = h(
      'thead',
      {},
      h(
        'tr',
        {},
        h('th', { scope: 'col' }),
        gate.modes.map((mode) =>
          h(
            'th',
            { scope: 'col', 'data-mode': mode.id },
            h('button', { type: 'button', 'data-mode': mode.id, text: mode.name })
          )
        )
      )
    );
    const body = h(
      'tbody',
      {},
      gate.kinds.map((kind) =>
        h(
          'tr',
          {},
          h('th', { scope: 'row' }, kind.name, h('em', { text: kind.call })),
          gate.modes.map((mode) =>
            h('td', {
              'data-mode': mode.id,
              'data-verdict': gate.matrix[mode.id][kind.id],
              text: L().ui.verdicts[gate.matrix[mode.id][kind.id]],
            })
          )
        )
      )
    );
    matrixEl.replaceChildren(h('table', { class: 'matrix' }, head, body));
  };

  const renderAsk = () => {
    const prompts = {
      manual: {
        q: 'Do you want to make this edit to login.rs?',
        options: [
          { key: '1', label: 'Yes' },
          { key: '2', label: 'Yes, allow all edits during this session (shift+tab)', to: 'edit' },
          { key: '3', label: 'No' },
        ],
      },
      edit: {
        q: 'Do you want to run this command?',
        options: [
          { key: '1', label: 'Yes' },
          { key: '2', label: 'Yes, and don’t ask again for cargo test in this project' },
          { key: '3', label: 'No' },
        ],
      },
    };
    const prompt = prompts[gateMode];
    if (prompt) {
      askEl.replaceChildren(
        h('p', { class: 'ask-q', text: prompt.q }),
        h(
          'div',
          { class: 'ask-options' },
          prompt.options.map((option) =>
            h(
              'button',
              { type: 'button', 'data-choice': option.key, 'data-to': option.to || '' },
              h('kbd', { text: option.key }),
              option.label
            )
          )
        )
      );
      return;
    }
    if (gateMode === 'auto') {
      askEl.replaceChildren(
        h(
          'p',
          { class: 'ask-flow' },
          h('span', { text: L().ui.gateFlow[0] }),
          h('i', { text: '→' }),
          h('span', { text: L().ui.gateFlow[1] }),
          h('i', { text: '→' }),
          h('span', { text: L().ui.gateFlow[2] })
        )
      );
      return;
    }
    askEl.replaceChildren(
      h('p', { class: 'ask-note', text: L().ui.gateMasterNote })
    );
  };

  const renderGate = () => {
    const mode = gate.modes.find((m) => m.id === gateMode);
    $$('[data-mode]', matrixEl).forEach((cell) => {
      if (cell.tagName === 'TH' || cell.tagName === 'TD') {
        cell.dataset.modeOn = String(cell.dataset.mode === gateMode);
      }
    });
    modeCard.replaceChildren(
      h('h3', { text: mode.name }),
      h('p', { text: mode.desc }),
      h('p', { class: 'fine', text: gate.notes[mode.id] })
    );
    renderAsk();
  };

  buildMatrix();
  renderGate();

  gateEl.addEventListener('click', (event) => {
    const choice = event.target.closest('[data-choice]');
    if (choice && choice.dataset.to) {
      gateMode = choice.dataset.to;
      renderGate();
      return;
    }
    const mode = event.target.closest('[data-mode]');
    if (mode && gate.modes.some((m) => m.id === mode.dataset.mode)) {
      gateMode = mode.dataset.mode;
      renderGate();
    }
  });

  /* ── 05 连 ───────────────────────────────────────────────────────── */

  const nodesEl = $('[data-nodes]');
  const renderNodes = () => {
    if (!nodesEl) return;
    nodesEl.replaceChildren(
      ...DATA.providers.groups.map((group) =>
        h(
          'div',
          { class: 'node-group' },
          h('h3', {}, L().nodeGroups[group.id] || group.name, h('b', { text: String(group.count) })),
          h(
            'ul',
            { class: 'node-list' },
            DATA.providers.items
              .filter((item) => item.group === group.id)
              .map((item) =>
                h(
                  'li',
                  {},
                  h('img', { src: `assets/brands/${item.file}.png`, alt: '', loading: 'lazy', width: 20, height: 20 }),
                  item.name
                )
              )
          )
        )
      )
    );
  };
  renderNodes();

  /* ── 06 色 ───────────────────────────────────────────────────────── */

  const swatchesEl = $('[data-swatches]');
  const themeNameEl = $('[data-theme-name]');
  const THEME_LABEL = '本页纸面（默认）';

  const setTheme = (id) => {
    root.dataset.theme = id;
    if (themeNameEl) {
      const found = DATA.themes.find((t) => t.id === id);
      themeNameEl.textContent = found ? found.name : L().themeDefault || THEME_LABEL;
    }
    $$('.swatch', swatchesEl).forEach((swatch) => {
      swatch.setAttribute('aria-pressed', String(swatch.dataset.theme === id));
    });
    const meta = $('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', getComputedStyle(root).getPropertyValue('--bg').trim() || '#f5f2eb');
    readPalette();
    reink();
    if (still()) drawStrip(lastTime || 0);
  };

  if (swatchesEl) {
    swatchesEl.replaceChildren(
      ...DATA.themes.map((theme) =>
        h(
          'button',
          {
            class: 'swatch',
            type: 'button',
            'data-theme': theme.id,
            'aria-pressed': 'false',
            'aria-label': theme.name,
          },
          h('i'),
          h('span', { class: 'swatch-name', text: theme.name })
        )
      )
    );
    swatchesEl.addEventListener('click', (event) => {
      const swatch = event.target.closest('.swatch');
      if (swatch) setTheme(swatch.dataset.theme);
    });
  }
  const themeReset = $('[data-theme-reset]');
  if (themeReset) themeReset.addEventListener('click', () => setTheme('paper'));

  /* ── 08 装 ───────────────────────────────────────────────────────── */

  const tabs = $$('.tabs button');
  const panes = $$('.prompt');
  tabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      tabs.forEach((t) => t.setAttribute('aria-selected', String(t === tab)));
      panes.forEach((pane) => {
        pane.hidden = pane.dataset.pane !== tab.dataset.os;
      });
    });
  });

  const typeInto = (code) => {
    const full = code.dataset.cmd || '';
    if (still()) {
      code.textContent = full;
      return;
    }
    let i = 0;
    let seed = 7;
    code.textContent = '';
    const step = () => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      i += 1;
      code.textContent = full.slice(0, i);
      if (i < full.length) setTimeout(step, 14 + (seed % 18));
    };
    step();
  };

  const installPlate = $('#install');
  if (installPlate) {
    new IntersectionObserver(
      (entries, observer) => {
        if (!entries[0].isIntersecting) return;
        observer.disconnect();
        $$('[data-type]', installPlate).forEach(typeInto);
      },
      { threshold: 0.25 }
    ).observe(installPlate);
  }

  const copyText = async (text) => {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      const area = h('textarea', { 'aria-hidden': 'true' });
      area.value = text;
      area.style.position = 'fixed';
      area.style.opacity = '0';
      doc.body.append(area);
      area.select();
      let ok = false;
      try {
        ok = doc.execCommand('copy');
      } catch {
        ok = false;
      }
      area.remove();
      return ok;
    }
  };

  doc.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-copy]');
    if (!button) return;
    const source = doc.getElementById(button.dataset.copy);
    const status = doc.getElementById(button.dataset.status);
    if (!source) return;
    const ok = await copyText(source.textContent.trim());
    if (status) status.textContent = ok ? L().copyOk : L().copyFail;
  });

  /* ── jumps ───────────────────────────────────────────────────────── */

  doc.addEventListener('click', (event) => {
    const trigger = event.target.closest('[data-goto]');
    if (!trigger) return;
    const target = $(trigger.dataset.goto);
    if (!target) return;
    event.preventDefault();
    if (trigger.dataset.lens) measureLens.select(trigger.dataset.lens);
    if (trigger.dataset.metric) setMetric(trigger.dataset.metric);
    target.scrollIntoView({ behavior: still() ? 'auto' : 'smooth', block: 'start' });
    history.replaceState(null, '', trigger.dataset.goto);
  });

  /* ── the command palette ─────────────────────────────────────────── */

  const palette = $('#palette');
  const paletteInput = $('#palette-input');
  const paletteList = $('#palette-list');
  let paletteItems = [];
  let paletteIndex = 0;

  const getCommands = () => [
    ...plates.map((plate) => ({
      label: `${L().paletteJumpPrefix} ${plate.dataset.plate} ${plate.dataset.name}`,
      hint: plate.id,
      run: () => plate.scrollIntoView({ behavior: still() ? 'auto' : 'smooth' }),
    })),
    {
      label: L().paletteCopyCmd,
      hint: 'install',
      run: () => {
        const source = doc.getElementById('install-command');
        if (source) copyText(source.textContent.trim());
      },
    },
    ...['sheet', 'rank', 'field', 'parallel', 'heat', 'table'].map((view) => ({
      label: `${L().paletteLensPrefix}${L().measureLensNames[view]}`,
      hint: 'lens',
      run: () => {
        measureLens.select(view);
        $('#measure').scrollIntoView({ behavior: still() ? 'auto' : 'smooth' });
      },
    })),
    ...DATA.themes.map((theme) => ({
      label: `${L().paletteThemePrefix}${theme.name}`,
      hint: 'theme',
      run: () => setTheme(theme.id),
    })),
    { label: L().themeReset, hint: 'theme', run: () => setTheme('paper') },
    {
      label: still() ? L().paletteMotionOn : L().paletteMotionOff,
      hint: 'motion',
      run: () => motionToggle && motionToggle.click(),
    },
  ];

  const renderPalette = (query) => {
    const q = query.trim().toLowerCase();
    paletteItems = getCommands().filter((cmd) => !q || cmd.label.toLowerCase().includes(q) || cmd.hint.includes(q));
    paletteIndex = 0;
    paletteList.replaceChildren(
      ...paletteItems.map((cmd, i) =>
        h(
          'button',
          { class: 'palette-item', type: 'button', role: 'option', 'aria-selected': String(i === 0) },
          cmd.label,
          h('span', { text: cmd.hint })
        )
      )
    );
  };

  const selectPaletteItem = (index) => {
    paletteIndex = (index + paletteItems.length) % Math.max(1, paletteItems.length);
    $$('.palette-item', paletteList).forEach((item, i) => {
      item.setAttribute('aria-selected', String(i === paletteIndex));
      if (i === paletteIndex) item.scrollIntoView({ block: 'nearest' });
    });
  };

  const openPalette = () => {
    if (!palette) return;
    palette.hidden = false;
    paletteInput.value = '';
    renderPalette('');
    paletteInput.focus();
  };
  const closePalette = () => {
    if (!palette) return;
    palette.hidden = true;
  };

  const paletteOpen = $('[data-palette-open]');
  if (paletteOpen) paletteOpen.addEventListener('click', openPalette);
  if (palette) {
    palette.addEventListener('click', (event) => {
      if (event.target === palette) closePalette();
    });
    paletteInput.addEventListener('input', () => renderPalette(paletteInput.value));
    paletteInput.addEventListener('keydown', (event) => {
      if (event.key === 'ArrowDown') {
        event.preventDefault();
        selectPaletteItem(paletteIndex + 1);
      } else if (event.key === 'ArrowUp') {
        event.preventDefault();
        selectPaletteItem(paletteIndex - 1);
      } else if (event.key === 'Enter') {
        event.preventDefault();
        const cmd = paletteItems[paletteIndex];
        closePalette();
        if (cmd) cmd.run();
      } else if (event.key === 'Escape') {
        closePalette();
      }
    });
    paletteList.addEventListener('click', (event) => {
      const item = event.target.closest('.palette-item');
      if (!item) return;
      const cmd = paletteItems[$$('.palette-item', paletteList).indexOf(item)];
      closePalette();
      if (cmd) cmd.run();
    });
  }

  doc.addEventListener('keydown', (event) => {
    if (event.key === '/' && !event.metaKey && !event.ctrlKey) {
      const tag = doc.activeElement && doc.activeElement.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') return;
      event.preventDefault();
      if (palette && palette.hidden) openPalette();
      else closePalette();
    } else if (event.key === 'Escape' && palette && !palette.hidden) {
      closePalette();
    }
  });

  /* ── the reticle ─────────────────────────────────────────────────── */

  const reticleCanvas = $('#reticle');
  const fine = matchMedia('(pointer: fine)').matches;
  if (reticleCanvas && fine) {
    const ctx = reticleCanvas.getContext('2d');
    const ring = { x: -100, y: -100, vx: 0, vy: 0, tx: -100, ty: -100, r: 13, tr: 13, on: false };
    const size = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      reticleCanvas.width = Math.round(window.innerWidth * dpr);
      reticleCanvas.height = Math.round(window.innerHeight * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    size();
    window.addEventListener('resize', size);

    doc.addEventListener('pointermove', (event) => {
      ring.tx = event.clientX;
      ring.ty = event.clientY;
      ring.on = true;
      const over = event.target.closest && event.target.closest('a, button, [role="button"], [tabindex]');
      ring.tr = over ? 21 : 13;
    }, { passive: true });
    doc.addEventListener('pointerleave', () => {
      ring.on = false;
    });

    let last = performance.now();
    const run = (now) => {
      const dt = Math.min(0.033, (now - last) / 1000);
      last = now;
      const k = 190;
      const c = 2 * Math.sqrt(k);
      ring.vx += ((ring.tx - ring.x) * k - ring.vx * c) * dt;
      ring.vy += ((ring.ty - ring.y) * k - ring.vy * c) * dt;
      ring.x += ring.vx * dt;
      ring.y += ring.vy * dt;
      ring.r += (ring.tr - ring.r) * Math.min(1, dt * 12);

      ctx.clearRect(0, 0, window.innerWidth, window.innerHeight);
      if (ring.on && !still()) {
        ctx.strokeStyle = rgba(tones.accent, 0.55);
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.arc(ring.x, ring.y, ring.r, 0, TAU);
        ctx.stroke();
      }
      requestAnimationFrame(run);
    };
    requestAnimationFrame(run);
  }

  /* ── reveal ──────────────────────────────────────────────────────── */

  const REVEAL = [
    '[data-reveal]',
    '.plate-head > *',
    '.measure-bar',
    '.measure-body',
    '.measure-notes',
    '.spinners li',
    '.record > *',
    '.gate > *',
    '.node-group',
    '.themes > *',
    '.todo li',
    '.install > *',
    '.plate-foot',
  ].join(', ');

  plates.forEach((plate) => {
    $$(REVEAL, plate).forEach((node, i) => {
      if (!node.hasAttribute('data-reveal')) node.setAttribute('data-reveal', '');
      if (!node.dataset.i) node.style.setProperty('--i', Math.min(i, 8));
      else node.style.setProperty('--i', node.dataset.i);
    });
  });

  const revealAll = () => $$('[data-reveal]').forEach((node) => node.classList.add('is-in'));

  if ('IntersectionObserver' in window) {
    const io = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          entry.target.classList.add('is-in');
          io.unobserve(entry.target);
        });
      },
      { rootMargin: '0px 0px -12% 0px', threshold: 0.06 }
    );
    $$('[data-reveal]').forEach((node) => io.observe(node));
  } else {
    revealAll();
  }

  /* ── the four headline numbers count up once, on arrival ─────────── */

  const countUp = (node) => {
    const target = parseFloat(node.textContent);
    const digits = (node.textContent.split('.')[1] || '').length;
    if (!Number.isFinite(target) || still()) return;
    const start = performance.now();
    const duration = 900;
    node.textContent = (0).toFixed(digits);
    const step = (now) => {
      const t = clamp((now - start) / duration);
      node.textContent = (target * (1 - (1 - t) ** 4)).toFixed(digits);
      if (t < 1) requestAnimationFrame(step);
      else node.textContent = target.toFixed(digits);
    };
    requestAnimationFrame(step);
  };

  const figureNodes = $$('.figures b');
  if (figureNodes.length && 'IntersectionObserver' in window) {
    const figureObserver = new IntersectionObserver(
      (entries, observer) => {
        if (!entries.some((entry) => entry.isIntersecting)) return;
        observer.disconnect();
        figureNodes.forEach(countUp);
      },
      { threshold: 0.5 }
    );
    figureObserver.observe(figureNodes[0]);
  }

  /* ── go ──────────────────────────────────────────────────────────── */

  readPalette();
  sizeFrames();
  window.addEventListener('resize', () => {
    sizeFrames();
    drawStrip(lastTime || 0);
    lensGroups.forEach((lens) => lens.place());
  });
  if (doc.fonts && doc.fonts.ready) {
    doc.fonts.ready.then(() => {
      sizeFrames();
      lensGroups.forEach((lens) => lens.place());
      drawStrip(lastTime || 0);
    });
  }
  onMotion(() => {
    if (still()) {
      drawStrip(lastTime || 0);
      spinners.forEach((spinner) => paintSpinner(spinner, 700));
    }
  });
  /* ── bilingual i18n (zh / en, auto-detected + HUD toggle) ────────── */

  const setTitleWithEm = (el, text) => {
    if (!el) return;
    const wasIn = el.classList.contains('is-in');
    el.textContent = '';
    const m = text.match(/^(.*?)<em>(.*?)<\/em>(.*)$/);
    if (m) {
      if (m[1]) el.append(doc.createTextNode(m[1]));
      el.append(h('em', { text: m[2] }));
      if (m[3]) el.append(doc.createTextNode(m[3]));
    } else {
      el.textContent = text;
    }
    split(el);
    if (wasIn) el.classList.add('is-in');
  };

  const applyLang = (lang, persist = false) => {
    root.dataset.lang = lang === 'en' ? 'en' : 'zh';
    root.lang = root.dataset.lang === 'en' ? 'en' : 'zh-CN';
    if (persist) {
      try {
        localStorage.setItem('zeroth-lang', root.dataset.lang);
      } catch (e) {}
    }
    const t = L();
    if (!t || !t.plateNames) return;

    const langBtn = $('[data-lang-toggle]');
    if (langBtn) {
      langBtn.textContent = root.dataset.lang === 'en' ? '中' : 'EN';
      langBtn.setAttribute('aria-label', root.dataset.lang === 'en' ? '切换为中文' : 'Switch to English');
    }

    doc.title = t.title;
    /* The head's share tags follow the language too: they are static Chinese
       markup in index.html, so an English visitor used to share a Chinese
       card. */
    const setMeta = (selector, value) => {
      const el = $(selector);
      if (el && value) el.setAttribute('content', value);
    };
    setMeta('meta[name="description"]', t.metaDescription);
    setMeta('meta[property="og:title"]', t.title);
    setMeta('meta[property="og:description"]', t.ogDescription);
    setMeta('meta[property="og:locale"]', t.ogLocale);
    setMeta('meta[name="twitter:title"]', t.title);
    setMeta('meta[name="twitter:description"]', t.ogDescription);
    const skipEl = $('.skip');
    if (skipEl) skipEl.textContent = t.skip;
    const motionBtn = $('[data-motion-toggle]');
    if (motionBtn) {
      motionBtn.textContent = t.motion;
      motionBtn.setAttribute('aria-label', t.motionAria);
    }
    const palBtn = $('[data-palette-open]');
    if (palBtn) palBtn.setAttribute('aria-label', t.paletteAria);

    plates.forEach((p, idx) => {
      if (t.plateNames[idx]) p.dataset.name = t.plateNames[idx];
      if (ticks[idx] && t.plateNames[idx]) ticks[idx].setAttribute('aria-label', t.plateNames[idx]);
    });

    const edgeSets = [t.heroEdge, t.measureEdge, t.waitEdge, t.recordEdge, t.gateEdge, t.nodesEdge, t.themesEdge, t.todoEdge, t.installEdge];
    plates.forEach((p, idx) => {
      const spans = $$('.edge span', p);
      (edgeSets[idx] || []).forEach((txt, j) => {
        if (spans[j]) spans[j].textContent = txt;
      });
    });

    const heroLine = $('.hero-line');
    if (heroLine) {
      const wasIn = heroLine.classList.contains('is-in');
      heroLine.textContent = t.heroLine;
      split(heroLine);
      if (wasIn) heroLine.classList.add('is-in');
    }
    const heroLede = $('.hero-lede');
    if (heroLede) heroLede.textContent = t.heroLede;
    const copyEl = $('.hero .pill-act');
    if (copyEl) copyEl.textContent = t.copy;
    $$('#copy-status, #copy-status-2').forEach((el) => {
      el.textContent = t.fineMeta;
    });
    $$('.figures li span').forEach((s, i) => {
      if (t.figures[i]) s.textContent = t.figures[i];
    });
    $$('.frame-edge').forEach((e, i) => {
      const spans = $$('span', e);
      const pair = t.frameEdges[i];
      if (pair) {
        if (spans[0]) spans[0].textContent = pair[0];
        if (spans[1]) spans[1].textContent = pair[1];
      }
    });

    const stripCap = $('#strip-cap');
    if (stripCap && thetaOut) {
      stripCap.replaceChildren(
        doc.createTextNode(t.stripCapPrefix),
        thetaOut,
        doc.createTextNode(t.stripCapSuffix)
      );
    }

    [
      ['#measure-title', t.measureTitle],
      ['#wait-title', t.waitTitle],
      ['#record-title', t.recordTitle],
      ['#gate-title', t.gateTitle],
      ['#nodes-title', t.nodesTitle],
      ['#themes-title', t.themesTitle],
      ['#todo-title', t.todoTitle],
      ['#install-title', t.installTitle],
    ].forEach(([sel, txt]) => setTitleWithEm($(sel), txt));

    const leads = ['', t.measureLead, t.waitLead, t.recordLead, t.gateLead, t.nodesLead, t.themesLead, t.todoLead, ''];
    plates.forEach((p, idx) => {
      const leadEl = $('.plate-lead', p);
      if (leadEl && leads[idx]) leadEl.textContent = leads[idx];
    });

    const foots = [null, t.measureFoot, t.waitFoot, t.recordFoot, t.gateFoot, t.nodesFoot, t.themesFoot, t.todoFoot, null];
    plates.forEach((p, idx) => {
      const cap = $('.cap', p);
      const pair = foots[idx];
      if (cap && pair) cap.replaceChildren(h('b', { text: pair[0] }), doc.createTextNode(pair[1]));
    });

    $$('[data-lens-group="measure"] button').forEach((b, i) => {
      if (t.measureLenses[i]) b.textContent = t.measureLenses[i];
    });
    $$('[data-lens-group="scale"] button').forEach((b, i) => {
      if (t.scaleLenses[i]) b.textContent = t.scaleLenses[i];
    });
    $$('.measure-notes h3').forEach((h3, i) => {
      if (t.measureNotes[i]) h3.textContent = t.measureNotes[i];
    });
    $$('[data-lens-group="record"] button').forEach((b, i) => {
      if (t.recordLenses[i]) b.textContent = t.recordLenses[i];
    });
    const recFine = $('.record .fine');
    if (recFine) recFine.textContent = t.recordFine;

    $$('.todo li').forEach((li, i) => {
      const pair = t.todoItems[i];
      if (!pair) return;
      const b = $('b', li);
      const s = $('span', li);
      if (b) b.textContent = pair[0];
      if (s) s.textContent = pair[1];
    });

    const installAct = $('#install .pill-act');
    if (installAct) installAct.textContent = t.installCopy;
    const installLinks = [t.installRelease, t.installScript];
    $$('#install .cta a').forEach((a, i) => {
      if (installLinks[i]) a.textContent = installLinks[i];
    });
    const winFine = $('#pane-win .fine');
    if (winFine) winFine.textContent = t.installWinNote;

    $$('.foot nav a').forEach((a, i) => {
      if (t.footerLinks[i]) a.textContent = t.footerLinks[i];
    });
    const footFine = $('.foot .fine');
    if (footFine) footFine.textContent = t.footerFine;

    const palInput = $('#palette-input');
    if (palInput) palInput.setAttribute('placeholder', t.palettePlaceholder);
    $$('.palette-foot span').forEach((s, i) => {
      if (t.paletteHints[i]) s.textContent = t.paletteHints[i];
    });

    DATA.bench.metrics.forEach((m) => {
      const src = t.bench.metrics[m.id];
      if (src) {
        m.name = src.name;
        m.short = src.short;
        m.what = src.what;
      }
    });
    DATA.bench.findings.forEach((f) => {
      if (t.bench.findings[f.metric]) f.text = t.bench.findings[f.metric];
    });
    DATA.bench.caveats = [...t.bench.caveats];
    DATA.bench.zerothNote = t.bench.zerothNote;

    DATA.gate.modes.forEach((m) => {
      if (t.gateModes[m.id]) m.desc = t.gateModes[m.id];
    });
    DATA.gate.notes = { ...t.gateNotes };
    DATA.gate.kinds.forEach((k) => {
      if (t.gateKinds[k.id]) k.name = t.gateKinds[k.id];
    });
    DATA.spinners.forEach((s) => {
      if (t.spinners[s.id]) s.desc = t.spinners[s.id];
    });
    $$('.spinner-desc').forEach((el, i) => {
      if (DATA.spinners[i]) el.textContent = DATA.spinners[i].desc;
    });
    if (t.session) {
      DATA.session.prompt = t.session.prompt;
      DATA.session.events = t.session.events.map((e) => ({ ...e }));
    }

    const themeName = $('[data-theme-name]');
    if (themeName && (root.dataset.theme === 'paper' || !root.dataset.theme)) {
      themeName.textContent = t.themeDefault;
    }
    const themeResetBtn = $('[data-theme-reset]');
    if (themeResetBtn) themeResetBtn.textContent = t.themeReset;

    renderView();
    renderDetail(state.selected);
    renderNotes();
    renderRecord();
    buildMatrix();
    renderGate();
    renderNodes();
    setActivePlate(activePlate);
    lensGroups.forEach((lens) => lens.place());
  };

  const langToggle = $('[data-lang-toggle]');
  if (langToggle) {
    langToggle.addEventListener('click', () => {
      applyLang(root.dataset.lang === 'en' ? 'zh' : 'en', true);
    });
  }
  if (root.dataset.lang === 'en') applyLang('en', false);

  drawStrip(0);
  requestAnimationFrame(runStrip);

  /* Everything wired: cancel boot.js's fallback (see its timer). One-way —
     a boot that already timed out keeps its content visible rather than
     hiding it again when the late script finishes. */
  if (root.dataset.boot !== 'failed') root.dataset.boot = 'ok';
})();
