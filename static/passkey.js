const decode = s => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
const encode = b => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

async function send(url, body) {
  const res = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  if (!res.ok) throw new Error(res.status);
  return res.json();
}

async function enable() {
  const { publicKey } = await send('/passkey/register/start', {});
  publicKey.challenge = decode(publicKey.challenge);
  publicKey.user.id = decode(publicKey.user.id);
  (publicKey.excludeCredentials || []).forEach(c => c.id = decode(c.id));
  publicKey.authenticatorSelection = { ...publicKey.authenticatorSelection, authenticatorAttachment: 'platform', residentKey: 'required', requireResidentKey: true, userVerification: 'required' };
  const c = await navigator.credentials.create({ publicKey });
  await send('/passkey/register/finish', {
    id: c.id, rawId: encode(c.rawId), type: c.type, extensions: {},
    response: { attestationObject: encode(c.response.attestationObject), clientDataJSON: encode(c.response.clientDataJSON) }
  });
  return 'Biometric login is on for this device.';
}

async function signIn() {
  const { publicKey } = await send('/passkey/login/start', {});
  publicKey.challenge = decode(publicKey.challenge);
  (publicKey.allowCredentials || []).forEach(c => c.id = decode(c.id));
  const c = await navigator.credentials.get({ publicKey });
  await send('/passkey/login/finish', {
    id: c.id, rawId: encode(c.rawId), type: c.type, extensions: {},
    response: {
      authenticatorData: encode(c.response.authenticatorData),
      clientDataJSON: encode(c.response.clientDataJSON),
      signature: encode(c.response.signature),
      userHandle: c.response.userHandle && encode(c.response.userHandle)
    }
  });
  location.href = '/';
}

async function disable() {
  await send('/passkey/remove', {});
  return 'Biometric login is off on all devices.';
}

const status = document.getElementById('passkey-status');
const failed = 'That did not work. Try again or use your password.';

document.querySelectorAll('[data-passkey]').forEach(el => {
  if (!window.PublicKeyCredential) return el.disabled = true;
  if (el.type !== 'checkbox') {
    el.addEventListener('click', async () => {
      el.disabled = true;
      try { await signIn(); } catch { status.textContent = failed; el.disabled = false; }
    });
    return;
  }
  const key = 'minto_bio_' + el.dataset.user;
  const stored = () => { try { return localStorage.getItem(key); } catch { return null; } };
  el.checked = el.dataset.has === 'true' && stored() === '1';
  el.addEventListener('change', async () => {
    el.disabled = true;
    try {
      status.textContent = await (el.checked ? enable() : disable());
      try { el.checked ? localStorage.setItem(key, '1') : localStorage.removeItem(key); } catch {}
    } catch {
      el.checked = !el.checked;
      status.textContent = failed;
    }
    el.disabled = false;
  });
});
