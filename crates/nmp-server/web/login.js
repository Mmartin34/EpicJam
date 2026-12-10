'use strict';
// Show / hide the password (the slashed eye means "currently hidden").
document.getElementById('eye').addEventListener('click', () => {
  const p = document.getElementById('p');
  const eye = document.getElementById('eye');
  const show = p.type === 'password';
  p.type = show ? 'text' : 'password';
  eye.classList.toggle('on', show);
  eye.setAttribute('aria-pressed', String(show));
  const label = show ? 'Hide password' : 'Show password';
  eye.setAttribute('aria-label', label); eye.title = label;
  p.focus();
});
document.getElementById('form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const err = document.getElementById('err');
  const go = document.getElementById('go');
  err.textContent = ''; go.disabled = true;
  try {
    const res = await fetch('/api/login', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ username: document.getElementById('u').value.trim(), password: document.getElementById('p').value }),
    });
    if (res.ok) { location.href = '/'; return; }
    err.textContent = (await res.json().catch(() => ({}))).error || `Error ${res.status}`;
  } catch { err.textContent = 'Server unreachable'; }
  go.disabled = false;
});
