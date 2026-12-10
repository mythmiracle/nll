'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { createMcpDomController, resolvePointInCss } = require('../tauri-web/mcp-agent.js');

function createFakeDom() {
  const clicks = [];
  const mouseEvents = [];
  const keyEvents = [];
  const inputEvents = [];

  class FakeElement {
    constructor(tag, { id = '', text = '', hidden = false, type = '', value = '', placeholder = '', rect = { left: 10, top: 20, width: 100, height: 30 }, options = [] } = {}) {
      this.nodeType = 1;
      this.tagName = tag.toUpperCase();
      this.id = id;
      this.innerText = text;
      this.textContent = text;
      this.hidden = hidden;
      this.type = type;
      this.value = value;
      this.placeholder = placeholder;
      this.disabled = false;
      this.checked = false;
      this.selectedIndex = 0;
      this.options = options;
      this.isConnected = true;
      this.attrs = {};
      this._rect = rect;
    }
    getAttribute(name) {
      return this.attrs[name] ?? null;
    }
    getBoundingClientRect() {
      return this._rect;
    }
    scrollIntoView() {}
    focus() {}
    click() {
      clicks.push(this.id || this.innerText);
    }
    dispatchEvent(ev) {
      if (ev.type.startsWith('mouse') || ev.type.startsWith('pointer') || ev.type === 'click' || ev.type === 'dblclick') {
        mouseEvents.push({ id: this.id || this.tagName, type: ev.type, clientX: ev.clientX, clientY: ev.clientY, button: ev.button });
      } else if (ev.type.startsWith('key')) {
        keyEvents.push({ id: this.id || this.tagName, type: ev.type, key: ev.key, ctrlKey: ev.ctrlKey });
      } else {
        inputEvents.push({ id: this.id || this.tagName, type: ev.type, value: this.value });
      }
      return true;
    }
  }

  const btnStart = new FakeElement('button', { id: 'btn-start', text: '다음 날로 진행' });
  const hiddenBtn = new FakeElement('button', { id: 'btn-hidden', text: '숨김 버튼', hidden: true });
  const inputName = new FakeElement('input', { id: 'inp-name', type: 'text', placeholder: '이름 입력', value: '' });
  const optA = { value: 'a', textContent: '일반 모드', selected: true };
  const optB = { value: 'b', textContent: '하드 모드', selected: false };
  const selectMode = new FakeElement('select', { id: 'sel-mode', value: 'a', options: [optA, optB] });
  const canvasEl = new FakeElement('canvas', { id: 'game-canvas', rect: { left: 0, top: 0, width: 800, height: 600 } });
  const body = new FakeElement('body', { id: 'body', text: '메인 광장\n다음 날로 진행' });

  const allInteractive = [btnStart, hiddenBtn, inputName, selectMode, canvasEl];
  let scrollTop = 0;

  const doc = {
    title: '테스트 게임',
    body,
    documentElement: body,
    activeElement: body,
    scrollingElement: { get scrollTop() { return scrollTop; }, set scrollTop(v) { scrollTop = v; }, scrollHeight: 2000 },
    querySelectorAll() {
      return allInteractive;
    },
    querySelector(sel) {
      if (sel.startsWith('#')) {
        const id = sel.slice(1);
        return allInteractive.find(e => e.id === id) || null;
      }
      return null;
    },
    elementFromPoint(x, y) {
      if (x >= 0 && x <= 800 && y >= 0 && y <= 600) return canvasEl;
      return body;
    },
  };

  const win = {
    location: { href: 'http://tauri.localhost/__game__/demo/index.html' },
    innerWidth: 1000,
    innerHeight: 500,
    scrollY: 0,
    scrollTo(x, y) { scrollTop = y; this.scrollY = y; },
    scrollBy(dx, dy) { scrollTop += dy; this.scrollY += dy; },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1' }),
    PointerEvent: function PointerEvent(t, i) { return { type: t, ...i }; },
    MouseEvent: function MouseEvent(t, i) { return { type: t, ...i }; },
    KeyboardEvent: function KeyboardEvent(t, i) { return { type: t, ...i }; },
    Event: function Event(t, i) { return { type: t, ...i }; },
    eval(code) { return globalThis.eval(code); },
  };

  return { doc, win, body, btnStart, inputName, selectMode, canvasEl, clicks, mouseEvents, keyEvents, inputEvents };
}

test('observe indexes visible interactive elements and tracks text diff', () => {
  const { doc, win, body } = createFakeDom();
  const ctrl = createMcpDomController();

  const first = ctrl.observe(doc, win);
  assert.equal(first.title, '테스트 게임');
  assert.equal(first.elementCount, 4); // hidden button excluded
  assert.deepEqual(first.elements.map(e => [e.ref, e.tag]), [
    ['e1', 'button'],
    ['e2', 'input'],
    ['e3', 'select'],
    ['e4', 'canvas'],
  ]);
  assert.match(first.text, /메인 광장/);

  body.innerText = '메인 광장\n주점으로 이동했습니다.';
  const second = ctrl.observe(doc, win, { diffOnly: true });
  assert.equal(second.text, '주점으로 이동했습니다.');
  assert.equal(second.diff, '주점으로 이동했습니다.');
});

test('click, typeText, selectOption, pressKey, and scroll dispatch expected DOM events', () => {
  const { doc, win, clicks, inputEvents, keyEvents, selectMode, inputName } = createFakeDom();
  const ctrl = createMcpDomController();
  ctrl.observe(doc, win);

  const cRes = ctrl.click(doc, win, { ref: 'e1' });
  assert.equal(cRes.clicked, true);
  assert.deepEqual(clicks, ['btn-start']);

  ctrl.typeText(doc, win, { selector: '#inp-name', text: '아리나', submit: true });
  assert.equal(inputName.value, '아리나');
  assert.ok(inputEvents.some(e => e.type === 'input'));
  assert.ok(inputEvents.some(e => e.type === 'change'));
  assert.ok(keyEvents.some(e => e.type === 'keydown' && e.key === 'Enter'));

  const sRes = ctrl.selectOption(doc, win, { ref: 'e3', label: '하드 모드' });
  assert.equal(sRes.value, 'b');
  assert.equal(selectMode.value, 'b');

  const scRes = ctrl.scroll(doc, win, { dy: 250 });
  assert.equal(scRes.scrollY, 250);
});

test('resolvePointInCss scales image pixel coordinates accurately to viewport CSS pixels', () => {
  const pt = resolvePointInCss(
    { x: 1000, y: 500, space: 'image', imageWidth: 2000, imageHeight: 1000 },
    { innerWidth: 1000, innerHeight: 500 }
  );
  assert.equal(pt.x, 500);
  assert.equal(pt.y, 250);

  const { doc, win, mouseEvents } = createFakeDom();
  const ctrl = createMcpDomController();
  const res = ctrl.clickAt(doc, win, {
    x: 400,
    y: 200,
    space: 'image',
    imageWidth: 2000,
    imageHeight: 1000,
    dragToX: 1200,
    dragToY: 600,
  });
  assert.equal(res.dragged, true);
  assert.equal(res.cssX, 200);
  assert.equal(res.cssY, 100);
  assert.equal(res.cssToX, 600);
  assert.equal(res.cssToY, 300);
  assert.ok(mouseEvents.some(e => e.type === 'pointerdown' && e.clientX === 200 && e.clientY === 100));
  assert.ok(mouseEvents.some(e => e.type === 'pointerup' && e.clientX === 600 && e.clientY === 300));
});
