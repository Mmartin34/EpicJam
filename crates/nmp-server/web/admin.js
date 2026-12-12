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

const BLOCK_CHOICES = [[15, '15 min'], [60, '1 hour'], [24 * 60, '1 day'], [7 * 24 * 60, '7 days'], [0, 'until unblocked']];
const NEVER = 2 ** 63; // u64::MAX from the server: blocked until unblocked
function blockedLabel(until) {
  if (until >= NEVER) return 'blocked';
  const d = new Date(until * 1000);
  const sameDay = d.toDateString() === new Date().toDateString();
  return `blocked until ${sameDay ? '' : d.toLocaleDateString() + ' '}${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
}

async function load() {
  me = me || await api('GET', '/api/me');
  $('version').textContent = `v${me.version}`;
  const users = await api('GET', '/api/users');
  $('users').replaceChildren(...users.map((u) => {
    const row = document.createElement('div');
    row.className = 'item';
    const self = u.username === me.username;
    const name = Object.assign(document.createElement('b'), { className: 'grow', textContent: u.username + (self ? ' (you)' : '') });
    const tag = Object.assign(document.createElement('span'), { className: 'tag' + (u.admin ? ' admin' : ''), textContent: u.admin ? 'admin' : 'musician' });
    const items = [name, tag];
    if (u.blocked_until != null) {
      items.push(Object.assign(document.createElement('span'), { className: 'tag blocked', textContent: blockedLabel(u.blocked_until) }));
    }
    const role = Object.assign(document.createElement('button'), { textContent: u.admin ? 'Remove admin' : 'Make admin' });
    role.onclick = () => act(() => api('PUT', `/api/users/${encodeURIComponent(u.username)}`, { admin: !u.admin }));
    const pw = Object.assign(document.createElement('button'), { textContent: 'Set password' });
    pw.onclick = () => {
      const p = prompt(`New password for ${u.username} (10+ characters):`);
      if (p) act(() => api('PUT', `/api/users/${encodeURIComponent(u.username)}`, { password: p }));
    };
    // Ends the audio session and logs out every browser; they may come back.
    const kick = Object.assign(document.createElement('button'), { textContent: 'Disconnect', title: 'End their audio session and log them out of the control room' });
    kick.disabled = self;
    kick.onclick = () => confirm(`Disconnect ${u.username} now (audio and control room)?`) &&
      act(() => api('POST', `/api/users/${encodeURIComponent(u.username)}/disconnect`));
    let block;
    if (u.blocked_until != null) {
      block = Object.assign(document.createElement('button'), { textContent: 'Unblock' });
      block.onclick = () => act(() => api('POST', `/api/users/${encodeURIComponent(u.username)}/unblock`));
    } else {
      block = document.createElement('select');
      block.title = 'Disconnect and refuse their logins (audio and control room) for a while';
      block.disabled = self;
      block.append(Object.assign(document.createElement('option'), { value: '', textContent: 'Block…' }),
        ...BLOCK_CHOICES.map(([m, label]) => Object.assign(document.createElement('option'), { value: String(m), textContent: label })));
      block.onchange = () => {
        const minutes = Number(block.value);
        const label = BLOCK_CHOICES.find(([m]) => m === minutes)?.[1];
        if (block.value !== '' && confirm(`Block ${u.username} (${label})? They are disconnected now.`)) {
          act(() => api('POST', `/api/users/${encodeURIComponent(u.username)}/block`, { minutes: minutes || null }));
        } else block.value = '';
      };
    }
    const del = Object.assign(document.createElement('button'), { className: 'danger', textContent: 'Delete' });
    del.onclick = () => confirm(`Delete user ${u.username}? They are disconnected immediately.`) &&
      act(() => api('DELETE', `/api/users/${encodeURIComponent(u.username)}`));
    row.append(...items, role, pw, kick, block, del);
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

$('stop-server').onclick = async () => {
  if (!confirm('Stop the EpicJam server now? Every musician is disconnected, and this page stops working until the server is started again on its machine.')) return;
  if (prompt('Type STOP to confirm:') !== 'STOP') return;
  $('stop-err').textContent = '';
  try {
    await api('POST', '/api/server/stop');
    $('stop-server').disabled = true;
    $('server-hint').textContent = 'stopping…';
    setTimeout(() => { $('server-hint').textContent = 'stopped: start it again on the server machine (see Help)'; }, 3000);
  } catch (e) { $('stop-err').textContent = e.message; }
};

load().catch((e) => { $('list-err').textContent = e.message; });
