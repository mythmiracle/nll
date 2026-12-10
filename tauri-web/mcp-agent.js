(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = api;
  }
  if (root && typeof root === 'object') {
    root.NllMcpAgent = api;
  }
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const INTERACTIVE_SELECTOR = [
    'button',
    'a[href]',
    'input',
    'textarea',
    'select',
    '[role="button"]',
    '[role="link"]',
    '[role="menuitem"]',
    '[role="tab"]',
    '[onclick]',
    '[tabindex]',
    'canvas',
  ].join(', ');

  function normalizeText(raw) {
    return String(raw || '')
      .replace(/\r\n/g, '\n')
      .split('\n')
      .map(line => line.replace(/\s+/g, ' ').trim())
      .filter(Boolean)
      .join('\n');
  }

  function isElementVisible(el, win) {
    if (!el || el.nodeType !== 1) return false;
    if (el.hidden === true) return false;
    if (el.getAttribute?.('aria-hidden') === 'true') return false;
    if (typeof win?.getComputedStyle === 'function') {
      try {
        const st = win.getComputedStyle(el);
        if (st) {
          if (st.display === 'none' || st.visibility === 'hidden') return false;
          if (Number.parseFloat(st.opacity || '1') <= 0) return false;
        }
      } catch (_) {}
    }
    if (typeof el.getBoundingClientRect === 'function') {
      try {
        const r = el.getBoundingClientRect();
        if (r && r.width <= 0 && r.height <= 0 && el.tagName !== 'OPTION') return false;
      } catch (_) {}
    }
    return true;
  }

  function collectVisibleText(doc, win) {
    const body = doc?.body || doc?.documentElement;
    if (!body) return '';
    const skipTags = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG']);
    if (typeof doc.createTreeWalker === 'function' && win?.NodeFilter) {
      const parts = [];
      const walker = doc.createTreeWalker(body, win.NodeFilter.SHOW_TEXT, {
        acceptNode(node) {
          let cur = node.parentElement || node.parentNode;
          while (cur && cur.nodeType === 1) {
            if (skipTags.has(cur.tagName)) return win.NodeFilter.FILTER_REJECT;
            if (!isElementVisible(cur, win)) return win.NodeFilter.FILTER_REJECT;
            cur = cur.parentElement || cur.parentNode;
          }
          return win.NodeFilter.FILTER_ACCEPT;
        },
      });
      let n;
      while ((n = walker.nextNode())) {
        const t = String(n.nodeValue || '').trim();
        if (t) parts.push(t);
      }
      if (parts.length) return normalizeText(parts.join('\n'));
    }
    return normalizeText(body.innerText || body.textContent || '');
  }

  function elementLabel(el) {
    const aria = el.getAttribute?.('aria-label');
    if (aria && aria.trim()) return aria.trim();
    const title = el.getAttribute?.('title');
    if (title && title.trim()) return title.trim();
    if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') {
      return (el.placeholder || el.value || el.name || '').trim();
    }
    if (el.tagName === 'SELECT') {
      const selOpt = el.options?.[el.selectedIndex];
      return (selOpt?.textContent || el.name || '').trim();
    }
    return normalizeText(el.innerText || el.textContent || '').slice(0, 120);
  }

  function elementRect(el) {
    if (typeof el.getBoundingClientRect !== 'function') {
      return { x: 0, y: 0, w: 0, h: 0 };
    }
    const r = el.getBoundingClientRect();
    return {
      x: Math.round(r.left || 0),
      y: Math.round(r.top || 0),
      w: Math.round(r.width || 0),
      h: Math.round(r.height || 0),
    };
  }

  function resolvePointInCss(opts, win) {
    const rawX = Number(opts?.x);
    const rawY = Number(opts?.y);
    if (!Number.isFinite(rawX) || !Number.isFinite(rawY)) {
      throw new Error('유효한 x, y 좌표가 필요합니다.');
    }
    const vw = Number(win?.innerWidth) || 1;
    const vh = Number(win?.innerHeight) || 1;
    let x = rawX;
    let y = rawY;
    let toX = Number.isFinite(Number(opts?.dragToX)) ? Number(opts.dragToX) : null;
    let toY = Number.isFinite(Number(opts?.dragToY)) ? Number(opts.dragToY) : null;

    if (opts?.space === 'image') {
      const iw = Number(opts.imageWidth);
      const ih = Number(opts.imageHeight);
      if (!Number.isFinite(iw) || !Number.isFinite(ih) || iw <= 0 || ih <= 0) {
        throw new Error('space="image" 사용 시 imageWidth, imageHeight(>0)가 필요합니다.');
      }
      x = (rawX * vw) / iw;
      y = (rawY * vh) / ih;
      if (toX !== null) toX = (toX * vw) / iw;
      if (toY !== null) toY = (toY * vh) / ih;
    }

    const clampX = v => Math.max(0, Math.min(Math.max(0, vw - 1), v));
    const clampY = v => Math.max(0, Math.min(Math.max(0, vh - 1), v));
    return {
      x: clampX(x),
      y: clampY(y),
      toX: toX !== null ? clampX(toX) : null,
      toY: toY !== null ? clampY(toY) : null,
    };
  }

  function createEvent(win, CtorName, type, init) {
    const Ctor = win?.[CtorName] || (typeof globalThis !== 'undefined' ? globalThis[CtorName] : null);
    if (typeof Ctor === 'function') {
      return new Ctor(type, init);
    }
    return { type, ...init };
  }

  function dispatchMouseAt(doc, win, target, clientX, clientY, { button = 'left', clicks = 1 } = {}) {
    if (!target || typeof target.dispatchEvent !== 'function') {
      throw new Error('클릭할 대상 DOM 요소를 찾지 못했습니다.');
    }
    const btnCode = button === 'right' ? 2 : button === 'middle' ? 1 : 0;
    const buttonsMask = button === 'right' ? 2 : button === 'middle' ? 4 : 1;
    const baseInit = {
      bubbles: true,
      cancelable: true,
      composed: true,
      view: win,
      clientX,
      clientY,
      button: btnCode,
      buttons: buttonsMask,
      pointerId: 1,
      pointerType: 'mouse',
      isPrimary: true,
    };

    const repeatCount = Math.max(1, Math.min(3, Number(clicks) || 1));
    target.focus?.({ preventScroll: true });
    for (let i = 0; i < repeatCount; i++) {
      target.dispatchEvent(createEvent(win, 'PointerEvent', 'pointerdown', baseInit));
      target.dispatchEvent(createEvent(win, 'MouseEvent', 'mousedown', baseInit));
      target.dispatchEvent(
        createEvent(win, 'PointerEvent', 'pointerup', { ...baseInit, buttons: 0 })
      );
      target.dispatchEvent(
        createEvent(win, 'MouseEvent', 'mouseup', { ...baseInit, buttons: 0 })
      );
      if (btnCode === 0) {
        if (typeof target.click === 'function' && i === 0) {
          target.click();
        } else {
          target.dispatchEvent(
            createEvent(win, 'MouseEvent', 'click', { ...baseInit, detail: i + 1, buttons: 0 })
          );
        }
      } else if (btnCode === 2 && i === 0) {
        target.dispatchEvent(
          createEvent(win, 'MouseEvent', 'contextmenu', { ...baseInit, buttons: 0 })
        );
      }
    }
    if (repeatCount >= 2 && btnCode === 0) {
      target.dispatchEvent(
        createEvent(win, 'MouseEvent', 'dblclick', { ...baseInit, detail: 2, buttons: 0 })
      );
    }
  }

  function createMcpDomController() {
    const refMap = new Map();
    let lastLines = [];

    function observe(doc, win, opts = {}) {
      if (!doc) throw new Error('실행 중인 게임 문서가 없습니다.');
      const maxTextChars = Math.max(500, Math.min(50000, Number(opts.maxTextChars) || 12000));
      const fullText = collectVisibleText(doc, win);
      const lines = fullText ? fullText.split('\n') : [];
      const prevSet = new Set(lastLines);
      const addedLines = lines.filter(line => !prevSet.has(line));
      lastLines = lines;

      const diffText = addedLines.join('\n');
      const rawOutText = opts.diffOnly ? diffText : fullText;
      const truncated = rawOutText.length > maxTextChars;
      const text = truncated ? rawOutText.slice(0, maxTextChars) + '\n...(truncated)' : rawOutText;

      refMap.clear();
      const rawList = Array.from(doc.querySelectorAll?.(INTERACTIVE_SELECTOR) || []);
      const seen = new Set();
      const elements = [];
      let idx = 0;

      for (const el of rawList) {
        if (seen.has(el)) continue;
        seen.add(el);
        if (!isElementVisible(el, win)) continue;
        idx++;
        const ref = `e${idx}`;
        refMap.set(ref, el);
        const tag = String(el.tagName || '').toLowerCase();
        const role = el.getAttribute?.('role') || (tag === 'a' ? 'link' : tag === 'button' ? 'button' : '');
        const item = {
          ref,
          tag,
          text: elementLabel(el),
          rect: elementRect(el),
        };
        if (el.type) item.type = String(el.type).toLowerCase();
        if (role) item.role = role;
        if (el.disabled) item.disabled = true;
        if (tag === 'input' || tag === 'textarea' || tag === 'select') {
          item.value = el.value ?? '';
          if (el.type === 'checkbox' || el.type === 'radio') item.checked = Boolean(el.checked);
        }
        elements.push(item);
        if (elements.length >= 300) break;
      }

      return {
        title: doc.title || '',
        url: win?.location?.href || '',
        text,
        diff: diffText,
        truncated,
        elementCount: elements.length,
        elements,
      };
    }

    function resolveTarget(doc, win, { ref, selector, text } = {}) {
      if (ref) {
        const el = refMap.get(String(ref));
        if (!el || el.isConnected === false) {
          throw new Error(`참조 요소 '${ref}'가 없거나 화면에서 사라졌습니다. game_observe를 다시 호출해 주세요.`);
        }
        return el;
      }
      if (selector) {
        const el = doc.querySelector?.(selector);
        if (!el) throw new Error(`셀렉터 '${selector}'에 일치하는 요소가 없습니다.`);
        return el;
      }
      if (text !== undefined && text !== null && String(text).trim()) {
        const needle = String(text).trim().toLowerCase();
        const candidates = Array.from(doc.querySelectorAll?.(INTERACTIVE_SELECTOR) || []).filter(el =>
          isElementVisible(el, win)
        );
        let exact = null;
        let partial = null;
        for (const el of candidates) {
          const lbl = elementLabel(el).toLowerCase();
          if (lbl === needle) {
            exact = el;
            break;
          }
          if (!partial && lbl.includes(needle)) {
            partial = el;
          }
        }
        if (exact || partial) return exact || partial;
        throw new Error(`텍스트 '${text}'와 일치하는 상호작용 요소를 찾지 못했습니다.`);
      }
      throw new Error('ref, selector 또는 text 중 하나가 필요합니다.');
    }

    function click(doc, win, opts = {}) {
      const el = resolveTarget(doc, win, opts);
      el.scrollIntoView?.({ block: 'center', inline: 'center' });
      const r = typeof el.getBoundingClientRect === 'function' ? el.getBoundingClientRect() : null;
      const cx = r ? Math.round((r.left || 0) + (r.width || 0) / 2) : 0;
      const cy = r ? Math.round((r.top || 0) + (r.height || 0) / 2) : 0;
      dispatchMouseAt(doc, win, el, cx, cy, { button: opts.button, clicks: opts.clicks });
      return { clicked: true, label: elementLabel(el), x: cx, y: cy };
    }

    function clickAt(doc, win, opts = {}) {
      const pts = resolvePointInCss(opts, win);
      const target = doc.elementFromPoint?.(pts.x, pts.y) || doc.body || doc.documentElement;
      if (!target) throw new Error('해당 좌표에서 요소를 찾을 수 없습니다.');

      if (pts.toX !== null && pts.toY !== null) {
        const downInit = {
          bubbles: true,
          cancelable: true,
          composed: true,
          view: win,
          clientX: pts.x,
          clientY: pts.y,
          button: 0,
          buttons: 1,
          pointerId: 1,
          pointerType: 'mouse',
          isPrimary: true,
        };
        target.dispatchEvent(createEvent(win, 'PointerEvent', 'pointerdown', downInit));
        target.dispatchEvent(createEvent(win, 'MouseEvent', 'mousedown', downInit));
        const steps = 4;
        for (let i = 1; i <= steps; i++) {
          const mx = pts.x + ((pts.toX - pts.x) * i) / steps;
          const my = pts.y + ((pts.toY - pts.y) * i) / steps;
          const moveTarget = doc.elementFromPoint?.(mx, my) || target;
          const mv = { ...downInit, clientX: mx, clientY: my };
          moveTarget.dispatchEvent(createEvent(win, 'PointerEvent', 'pointermove', mv));
          moveTarget.dispatchEvent(createEvent(win, 'MouseEvent', 'mousemove', mv));
        }
        const upTarget = doc.elementFromPoint?.(pts.toX, pts.toY) || target;
        const upInit = { ...downInit, clientX: pts.toX, clientY: pts.toY, buttons: 0 };
        upTarget.dispatchEvent(createEvent(win, 'PointerEvent', 'pointerup', upInit));
        upTarget.dispatchEvent(createEvent(win, 'MouseEvent', 'mouseup', upInit));
        return {
          dragged: true,
          cssX: pts.x,
          cssY: pts.y,
          cssToX: pts.toX,
          cssToY: pts.toY,
          targetTag: String(target.tagName || '').toLowerCase(),
        };
      }

      dispatchMouseAt(doc, win, target, pts.x, pts.y, {
        button: opts.button,
        clicks: opts.clicks,
      });
      return {
        clicked: true,
        cssX: pts.x,
        cssY: pts.y,
        targetTag: String(target.tagName || '').toLowerCase(),
      };
    }

    function pressKey(doc, win, opts = {}) {
      const key = String(opts.key || '');
      if (!key) throw new Error('key 값이 필요합니다.');
      const target = doc.activeElement || doc.body || doc.documentElement;
      if (!target || typeof target.dispatchEvent !== 'function') {
        throw new Error('키 입력 대상 요소를 찾지 못했습니다.');
      }
      const init = {
        bubbles: true,
        cancelable: true,
        composed: true,
        view: win,
        key,
        code: opts.code || (key.length === 1 ? `Key${key.toUpperCase()}` : key),
        ctrlKey: Boolean(opts.ctrl),
        altKey: Boolean(opts.alt),
        shiftKey: Boolean(opts.shift),
        metaKey: Boolean(opts.meta),
      };
      target.dispatchEvent(createEvent(win, 'KeyboardEvent', 'keydown', init));
      if (key.length === 1 || key === 'Enter') {
        target.dispatchEvent(createEvent(win, 'KeyboardEvent', 'keypress', init));
      }
      target.dispatchEvent(createEvent(win, 'KeyboardEvent', 'keyup', init));
      return { pressed: true, key };
    }

    function typeText(doc, win, opts = {}) {
      const el = resolveTarget(doc, win, opts);
      el.focus?.({ preventScroll: true });
      const text = String(opts.text ?? '');
      const nextVal = opts.clear === false ? String(el.value || '') + text : text;
      const proto =
        el.tagName === 'TEXTAREA'
          ? win?.HTMLTextAreaElement?.prototype
          : win?.HTMLInputElement?.prototype;
      const setter = proto && Object.getOwnPropertyDescriptor(proto, 'value')?.set;
      if (typeof setter === 'function') {
        setter.call(el, nextVal);
      } else {
        el.value = nextVal;
      }
      el.dispatchEvent?.(createEvent(win, 'Event', 'input', { bubbles: true }));
      el.dispatchEvent?.(createEvent(win, 'Event', 'change', { bubbles: true }));
      if (opts.submit) {
        pressKey(doc, win, { key: 'Enter', code: 'Enter' });
      }
      return { typed: true, value: el.value };
    }

    function selectOption(doc, win, opts = {}) {
      const el = resolveTarget(doc, win, opts);
      const options = Array.from(el.options || []);
      let picked = null;
      if (opts.value !== undefined && opts.value !== null) {
        picked = options.find(o => o.value === String(opts.value)) || null;
      }
      if (!picked && opts.label !== undefined && opts.label !== null) {
        const needle = String(opts.label).trim().toLowerCase();
        picked =
          options.find(o => String(o.textContent || '').trim().toLowerCase() === needle) ||
          options.find(o => String(o.textContent || '').toLowerCase().includes(needle)) ||
          null;
      }
      if (!picked) {
        throw new Error('조건에 맞는 <select> 옵션을 찾지 못했습니다.');
      }
      el.value = picked.value;
      picked.selected = true;
      el.dispatchEvent?.(createEvent(win, 'Event', 'input', { bubbles: true }));
      el.dispatchEvent?.(createEvent(win, 'Event', 'change', { bubbles: true }));
      return { selected: true, value: el.value, label: String(picked.textContent || '').trim() };
    }

    function scroll(doc, win, opts = {}) {
      if (opts.ref || opts.selector) {
        const el = resolveTarget(doc, win, opts);
        if (opts.to === 'top') el.scrollTop = 0;
        else if (opts.to === 'bottom') el.scrollTop = el.scrollHeight || 0;
        else {
          el.scrollLeft = (el.scrollLeft || 0) + (Number(opts.dx) || 0);
          el.scrollTop = (el.scrollTop || 0) + (Number(opts.dy) || 0);
        }
        return { scrolled: true, scrollTop: el.scrollTop, scrollLeft: el.scrollLeft };
      }
      const rootEl = doc.scrollingElement || doc.documentElement || doc.body;
      if (opts.to === 'top') {
        win.scrollTo?.(0, 0);
        if (rootEl) rootEl.scrollTop = 0;
      } else if (opts.to === 'bottom') {
        const h = rootEl?.scrollHeight || 999999;
        win.scrollTo?.(0, h);
        if (rootEl) rootEl.scrollTop = h;
      } else {
        const dx = Number(opts.dx) || 0;
        const dy = Number(opts.dy) || 0;
        if (typeof win.scrollBy === 'function') {
          win.scrollBy(dx, dy);
        } else if (rootEl) {
          rootEl.scrollLeft = (rootEl.scrollLeft || 0) + dx;
          rootEl.scrollTop = (rootEl.scrollTop || 0) + dy;
        }
      }
      return { scrolled: true, scrollY: win.scrollY ?? rootEl?.scrollTop ?? 0 };
    }

    async function waitFor(doc, win, opts = {}) {
      const timeoutMs = Math.max(100, Math.min(30000, Number(opts.timeoutMs) || 10000));
      const idleMs = Number(opts.idleMs) || 0;
      const absent = Boolean(opts.absent);
      const start = Date.now();
      let lastSignature = '';
      let stableSince = start;

      while (Date.now() - start <= timeoutMs) {
        if (opts.text) {
          const txt = collectVisibleText(doc, win);
          const has = txt.includes(String(opts.text));
          if (absent ? !has : has) return { satisfied: true, elapsedMs: Date.now() - start };
        } else if (opts.selector) {
          const el = doc.querySelector?.(opts.selector);
          const present = Boolean(el && isElementVisible(el, win));
          if (absent ? !present : present) return { satisfied: true, elapsedMs: Date.now() - start };
        } else {
          const sig = collectVisibleText(doc, win);
          const waitIdle = idleMs > 0 ? idleMs : 200;
          if (sig !== lastSignature) {
            lastSignature = sig;
            stableSince = Date.now();
          } else if (Date.now() - stableSince >= waitIdle) {
            return { satisfied: true, elapsedMs: Date.now() - start };
          }
        }
        await new Promise(resolve => setTimeout(resolve, 60));
      }
      throw new Error(`대기 조건 시간 초과 (${timeoutMs}ms)`);
    }

    async function evalScript(win, script) {
      if (!win || typeof win.eval !== 'function') {
        throw new Error('실행 중인 게임 JS 컨텍스트가 없습니다.');
      }
      const trimmed = String(script || '').trim();
      if (!trimmed) throw new Error('실행할 script가 비어 있습니다.');
      let res;
      try {
        res = win.eval(`(${trimmed})`);
      } catch (_) {
        res = win.eval(trimmed);
      }
      if (res && typeof res.then === 'function') {
        res = await res;
      }
      try {
        return { value: JSON.parse(JSON.stringify(res ?? null)) };
      } catch (_) {
        return { value: String(res) };
      }
    }

    return {
      observe,
      click,
      clickAt,
      typeText,
      selectOption,
      pressKey,
      scroll,
      waitFor,
      evalScript,
    };
  }

  function drawRoundedRectPath(ctx, x, y, w, h, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }

  async function renderShortcutIconFrames(iconUrl, mcpBadge = false, env = {}) {
    const doc = env.doc || (typeof document !== 'undefined' ? document : null);
    const Img = env.ImageCtor || (typeof Image !== 'undefined' ? Image : null);
    if (!doc) throw new Error('아이콘 렌더링을 위한 document가 없습니다.');

    let loadedImg = null;
    if (iconUrl && Img) {
      try {
        const resolved = new URL(iconUrl, typeof location !== 'undefined' ? location.href : 'http://tauri.localhost/').href;
        loadedImg = await new Promise((resolve, reject) => {
          const el = new Img();
          if (!resolved.startsWith('data:') && !resolved.startsWith('blob:')) {
            el.crossOrigin = 'anonymous';
          }
          el.onload = () => resolve(el);
          el.onerror = () => reject(new Error('icon load failed'));
          el.src = resolved;
        });
      } catch (_) {
        loadedImg = null;
      }
    }

    const sizes = [256, 64, 48, 32];
    const frames = [];
    let previewDataUrl = null;

    for (const size of sizes) {
      const canvas = doc.createElement('canvas');
      canvas.width = size;
      canvas.height = size;
      const ctx = canvas.getContext('2d');
      ctx.clearRect(0, 0, size, size);

      const radius = Math.round(size * 0.22);
      ctx.save();
      drawRoundedRectPath(ctx, 0, 0, size, size, radius);
      ctx.clip();

      if (loadedImg) {
        ctx.fillStyle = '#141720';
        ctx.fillRect(0, 0, size, size);
        const iw = loadedImg.naturalWidth || loadedImg.width || size;
        const ih = loadedImg.naturalHeight || loadedImg.height || size;
        const scale = Math.min(size / iw, size / ih);
        const dw = Math.max(1, Math.round(iw * scale));
        const dh = Math.max(1, Math.round(ih * scale));
        ctx.drawImage(loadedImg, Math.floor((size - dw) / 2), Math.floor((size - dh) / 2), dw, dh);
      } else {
        const grad = ctx.createLinearGradient(0, 0, size, size);
        grad.addColorStop(0, '#1e2538');
        grad.addColorStop(1, '#5e6ad2');
        ctx.fillStyle = grad;
        ctx.fillRect(0, 0, size, size);
        ctx.fillStyle = '#ffffff';
        ctx.font = `700 ${Math.round(size * 0.52)}px system-ui, sans-serif`;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('N', size / 2, size * 0.54);
      }
      ctx.restore();

      if (mcpBadge) {
        const pad = Math.max(1, Math.round(size * 0.03));
        if (size >= 48) {
          const bw = Math.round(size * 0.62);
          const bh = Math.round(size * 0.30);
          const bx = size - bw - pad;
          const by = size - bh - pad;
          const br = Math.round(bh * 0.42);
          ctx.save();
          drawRoundedRectPath(ctx, bx, by, bw, bh, br);
          ctx.fillStyle = '#0b101b';
          ctx.fill();
          ctx.lineWidth = Math.max(1.5, size * 0.025);
          ctx.strokeStyle = '#22d3ee';
          ctx.stroke();
          ctx.fillStyle = '#ecfeff';
          ctx.font = `800 ${Math.round(bh * 0.58)}px system-ui, monospace`;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText('MCP', bx + bw / 2, by + bh * 0.53);
          ctx.restore();
        } else {
          const r = Math.round(size * 0.24);
          const cx = size - r - pad;
          const cy = size - r - pad;
          ctx.save();
          ctx.beginPath();
          ctx.arc(cx, cy, r, 0, Math.PI * 2);
          ctx.fillStyle = '#0b101b';
          ctx.fill();
          ctx.lineWidth = 1.5;
          ctx.strokeStyle = '#22d3ee';
          ctx.stroke();
          ctx.fillStyle = '#ecfeff';
          ctx.font = `800 ${Math.round(r * 1.1)}px system-ui, sans-serif`;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText('M', cx, cy + 0.5);
          ctx.restore();
        }
      }

      if (size === 256 && typeof canvas.toDataURL === 'function') {
        previewDataUrl = canvas.toDataURL('image/png');
      }
      const pngBytes = await new Promise((resolve, reject) => {
        if (typeof canvas.toBlob === 'function') {
          canvas.toBlob(async blob => {
            if (!blob) return reject(new Error('PNG 인코딩 실패'));
            resolve(Array.from(new Uint8Array(await blob.arrayBuffer())));
          }, 'image/png');
        } else {
          reject(new Error('canvas.toBlob 미지원'));
        }
      });
      frames.push(pngBytes);
    }

    return { frames, previewDataUrl };
  }

  return {
    createMcpDomController,
    renderShortcutIconFrames,
    resolvePointInCss,
    normalizeText,
  };
});
