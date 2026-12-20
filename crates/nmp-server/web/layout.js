'use strict';
// Control room layout, saved per account on the server (GET/PUT/DELETE /api/me/layout):
// every card can be folded (chevron) and moved (drag its grip, the dotted handle left of
// its title); the video and chat sidebars fold to a rail and swap sides when one is
// dropped on the other. Layout only: nothing here touches the audio or the engine.
(() => {
  const $ = (id) => document.getElementById(id);
  const bento = document.querySelector('main.bento');
  const row = document.querySelector('.layout');
  const cards = () => [...bento.querySelectorAll(':scope > [data-card]')];
  const sides = () => [...row.querySelectorAll(':scope > [data-side]')];
  const DEFAULT_ORDER = cards().map((c) => c.dataset.card);
  const DEFAULT_SIDES = sides().map((s) => s.dataset.side);
  const SAVE_DELAY_MS = 500;
  // A card at least this share of the grid's width is "wide": drops go above / below it.
  const WIDE_SHARE = 0.6;

  let loaded = false;
  let saveTimer = 0;

  function current() {
    return {
      order: cards().map((c) => c.dataset.card),
      collapsed: [
        ...cards().filter((c) => c.classList.contains('folded')).map((c) => c.dataset.card),
        ...sides().filter((s) => s.classList.contains('collapsed')).map((s) => s.dataset.side),
      ],
      sides: sides().map((s) => s.dataset.side),
    };
  }

  function save() {
    if (!loaded) return;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      fetch('/api/me/layout', {
        // keepalive: a reload right after a move still saves it.
        method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(current()), keepalive: true,
      }).catch((e) => console.warn(e));
    }, SAVE_DELAY_MS);
  }

  // ---------- Folding ----------
  function setFolded(card, folded) {
    card.classList.toggle('folded', folded);
    const b = card.querySelector(':scope > .label > .fold');
    b.textContent = folded ? '▸' : '▾';
    b.title = folded ? 'Show this panel' : 'Fold this panel';
    b.setAttribute('aria-expanded', String(!folded));
  }

  function setSideCollapsed(side, collapsed) {
    side.classList.toggle('collapsed', collapsed);
    side.querySelector('.collapse').setAttribute('aria-expanded', String(!collapsed));
    document.dispatchEvent(new CustomEvent('epicjam:side', { detail: { side: side.dataset.side, collapsed } }));
  }

  // ---------- Applying a layout ----------
  function placeSides(order) {
    const els = new Map(sides().map((s) => [s.dataset.side, s]));
    const wanted = order.filter((id) => els.has(id));
    for (const id of DEFAULT_SIDES) if (!wanted.includes(id)) wanted.push(id);
    const [left, right] = wanted.map((id) => els.get(id));
    row.prepend(left);
    row.append(right);
    for (const [el, isLeft] of [[left, true], [right, false]]) {
      el.classList.toggle('left', isLeft);
      el.classList.toggle('right', !isLeft);
      // The chevron points to where the sidebar folds.
      el.querySelector('.collapse').textContent = isLeft ? '‹' : '›';
    }
  }

  function apply(layout) {
    const byId = new Map(cards().map((c) => [c.dataset.card, c]));
    const order = (layout.order || []).filter((id) => byId.has(id));
    // Cards the saved layout does not know (added by a newer server) keep their default place.
    DEFAULT_ORDER.forEach((id, i) => { if (!order.includes(id)) order.splice(Math.min(i, order.length), 0, id); });
    for (const id of order) bento.append(byId.get(id));
    const collapsed = new Set(layout.collapsed || []);
    for (const c of cards()) setFolded(c, collapsed.has(c.dataset.card));
    for (const s of sides()) setSideCollapsed(s, collapsed.has(s.dataset.side));
    placeSides(layout.sides || []);
  }

  // ---------- Controls added to every panel ----------
  function grip(title) {
    const g = document.createElement('span');
    g.className = 'grip';
    g.title = title;
    return g;
  }

  for (const card of cards()) {
    const label = card.querySelector(':scope > .label');
    label.prepend(grip('Drag to move this panel'));
    const fold = document.createElement('button');
    fold.className = 'fold';
    fold.addEventListener('click', () => { setFolded(card, !card.classList.contains('folded')); save(); });
    label.append(fold);
    setFolded(card, false);
  }
  for (const side of sides()) {
    side.querySelector('.side-head').prepend(grip('Drag onto the other sidebar to swap their sides'));
    side.querySelector('.collapse').addEventListener('click', () => { setSideCollapsed(side, true); save(); });
    side.querySelector('.rail').addEventListener('click', () => { setSideCollapsed(side, false); save(); });
  }

  // ---------- Dragging ----------
  // Only a press on a grip makes its panel draggable: the panels hold faders, inputs and
  // text that must stay usable and selectable.
  let dragged = null;
  const panels = () => [...cards(), ...sides()];
  document.addEventListener('pointerdown', (e) => {
    const panel = e.target.closest?.('.grip')?.closest('[data-card], [data-side]');
    if (panel) panel.draggable = true;
  });
  document.addEventListener('pointerup', () => {
    for (const el of panels()) if (el !== dragged) el.draggable = false;
  });

  function onDragStart(e) {
    const panel = e.currentTarget;
    // A link or an image inside a panel drags as usual.
    if (!panel.draggable || e.target !== panel) return;
    dragged = panel;
    e.dataTransfer.effectAllowed = 'move';
    // Firefox starts a drag only with some data.
    e.dataTransfer.setData('text/plain', panel.dataset.card || panel.dataset.side);
    requestAnimationFrame(() => panel.classList.add('dragging'));
  }

  function onDragEnd() {
    if (!dragged) return;
    dragged.classList.remove('dragging');
    dragged.draggable = false;
    dragged = null;
    for (const el of document.querySelectorAll('.drop-target')) el.classList.remove('drop-target');
    save();
  }

  for (const el of panels()) {
    el.addEventListener('dragstart', onDragStart);
    el.addEventListener('dragend', onDragEnd);
  }

  // Cards move live under the pointer, so the grid shows where the card lands.
  bento.addEventListener('dragover', (e) => {
    if (!dragged?.dataset.card) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
    const target = e.target.closest('[data-card]');
    if (!target || target.parentElement !== bento) {
      // Below the last card: to the end.
      const last = cards().at(-1);
      if (last !== dragged && e.clientY > last.getBoundingClientRect().bottom) bento.append(dragged);
      return;
    }
    if (target === dragged) return;
    const r = target.getBoundingClientRect();
    const wide = r.width >= bento.clientWidth * WIDE_SHARE;
    const before = wide ? e.clientY < r.top + r.height / 2 : e.clientX < r.left + r.width / 2;
    const ref = before ? target : target.nextElementSibling;
    if (ref !== dragged && dragged.nextElementSibling !== ref) bento.insertBefore(dragged, ref);
  });
  bento.addEventListener('drop', (e) => { if (dragged?.dataset.card) e.preventDefault(); });

  for (const side of sides()) {
    side.addEventListener('dragover', (e) => {
      if (!dragged?.dataset.side || dragged === side) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'move';
      side.classList.add('drop-target');
    });
    side.addEventListener('dragleave', (e) => {
      if (!side.contains(e.relatedTarget)) side.classList.remove('drop-target');
    });
    side.addEventListener('drop', (e) => {
      if (!dragged?.dataset.side || dragged === side) return;
      e.preventDefault();
      placeSides(sides().map((s) => s.dataset.side).reverse());
    });
  }

  // ---------- Reset, and loading the saved layout ----------
  $('layout-reset').addEventListener('click', () => {
    clearTimeout(saveTimer);
    apply({ order: DEFAULT_ORDER, collapsed: [], sides: DEFAULT_SIDES });
    fetch('/api/me/layout', { method: 'DELETE' }).catch((e) => console.warn(e));
  });

  // Sidebars folded in this browser before layouts were saved per account.
  function legacyCollapsed() {
    try { return DEFAULT_SIDES.filter((id) => localStorage.getItem(`epicjam.${id}.collapsed`) === '1'); } catch { return []; }
  }

  fetch('/api/me/layout').then((r) => (r.ok ? r.json() : {})).catch(() => ({})).then((layout) => {
    const saved = layout.order?.length || layout.collapsed?.length || layout.sides?.length;
    apply(saved ? layout : { collapsed: legacyCollapsed() });
    loaded = true;
  });
})();
