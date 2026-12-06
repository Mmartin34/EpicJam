'use strict';
// User names come from the server: always inserted with textContent.
const $ = (id) => document.getElementById(id);
async function api(method, path, body) {
  const res = await fetch(path, { method, headers: { 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  if (res.status === 401) { location.href = '/login'; throw new Error('login required'); }
  if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `Error ${res.status}`);
  return [201, 202, 204].includes(res.status) ? null : res.json();
}
let me = null;

async function load() {
  me = me || await api('GET', '/api/me');
  const users = await api('GET', '/api/users');
  $('users').replaceChildren(...users.map((u) => {
    const row = document.createElement('div');
    row.className = 'item';
    const name = Object.assign(document.createElement('b'), { className: 'grow', textContent: u.username + (u.username === me.username ? ' (you)' : '') });
    const tag = Object.assign(document.createElement('span'), { className: 'tag' + (u.admin ? ' admin' : ''), textContent: u.admin ? 'admin' : 'musician' });
    const role = Object.assign(document.createElement('button'), { textContent: u.admin ? 'Remove admin' : 'Make admin' });
    role.onclick = () => act(() => api('PUT', `/api/users/${encodeURIComponent(u.username)}`, { admin: !u.admin }));
    const pw = Object.assign(document.createElement('button'), { textContent: 'Set password' });
    pw.onclick = () => {
      const p = prompt(`New password for ${u.username} (10+ characters):`);
      if (p) act(() => api('PUT', `/api/users/${encodeURIComponent(u.username)}`, { password: p }));
    };
    const del = Object.assign(document.createElement('button'), { className: 'danger', textContent: 'Delete' });
    del.onclick = () => confirm(`Delete user ${u.username}? They are disconnected immediately.`) &&
      act(() => api('DELETE', `/api/users/${encodeURIComponent(u.username)}`));
    row.append(name, tag, role, pw, del);
    return row;
  }));
}

async function act(fn) {
  $('list-err').textContent = '';
  try { await fn(); } catch (e) { $('list-err').textContent = e.message; }
  // Changing your own role or password ends your session (redirect to login).
  load().catch(() => {});
}

$('create').addEventListener('submit', async (e) => {
  e.preventDefault();
  $('create-err').textContent = '';
  try {
    await api('POST', '/api/users', { username: $('nu').value.trim(), password: $('np').value, admin: $('na').checked });
    e.target.reset();
    load();
  } catch (err) { $('create-err').textContent = err.message; }
});

load().catch((e) => { $('list-err').textContent = e.message; });
