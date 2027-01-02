const make = (tag, props) => Object.assign(document.createElement(tag), props);

document.querySelectorAll('input:not([type=hidden]):not([type=checkbox]):not([type=radio])').forEach(input => {
  const label = make('label', { textContent: input.placeholder.replace(/ \(.*/, ''), htmlFor: input.name });
  input.id = input.name;
  input.removeAttribute('placeholder');
  input.before(label);
  if (input.type !== 'password') return;
  const fresh = input.autocomplete === 'new-password';
  let confirm, last = input;
  if (fresh) {
    const hint = make('p', { textContent: 'Use 8 or more characters.' });
    hint.setAttribute('aria-live', 'polite');
    confirm = make('input', { type: 'password', id: 'confirm', required: true, autocomplete: 'new-password' });
    input.after(hint, make('label', { textContent: 'Confirm password', htmlFor: 'confirm' }), confirm);
    last = confirm;
    const check = () => {
      const v = input.value;
      const score = [v.length >= 12, /[a-z]/.test(v) && /[A-Z]/.test(v), /\d/.test(v), /\W/.test(v)].filter(Boolean).length;
      hint.textContent = v.length < 8 ? 'Use 8 or more characters.' : 'Strength: ' + ['weak', 'weak', 'fair', 'good', 'strong'][score];
      confirm.setCustomValidity(confirm.value && confirm.value !== v ? 'Passwords do not match.' : '');
    };
    input.addEventListener('input', check);
    confirm.addEventListener('input', check);
  }
  const toggle = make('button', { type: 'button', className: 'quiet', textContent: 'Show password' });
  toggle.addEventListener('click', () => {
    const show = input.type === 'password';
    [input, confirm].forEach(f => f && (f.type = show ? 'text' : 'password'));
    toggle.textContent = show ? 'Hide password' : 'Show password';
  });
  last.after(toggle);
});

addEventListener('submit', e => {
  if (e.defaultPrevented) return;
  document.body.classList.add('busy');
  e.target.querySelectorAll('button:not([type=button])').forEach(b => b.disabled = true);
});
addEventListener('pageshow', e => {
  if (!e.persisted) return;
  document.body.classList.remove('busy');
  document.querySelectorAll('button:disabled').forEach(b => b.disabled = false);
});

const msg = new URLSearchParams(location.search).get('msg');
if (msg === 'sent' || msg === 'resent') {
  const button = document.querySelector('form button:not([type=button])');
  const text = button.textContent;
  let left = 60;
  const tick = () => {
    button.disabled = left > 0;
    button.textContent = left > 0 ? `Resend in ${left--}s` : text;
    if (button.disabled) setTimeout(tick, 1000);
  };
  tick();
}

const dialog = document.getElementById('password-dialog');
if (dialog && msg === 'badpass') dialog.showModal();

document.querySelector('form[action="/logout"]')?.addEventListener('submit', async e => {
  if (!navigator.serviceWorker) return;
  e.preventDefault();
  const form = e.target;
  try {
    const sub = await (await navigator.serviceWorker.getRegistration())?.pushManager?.getSubscription();
    if (sub) {
      await fetch('/push/unsubscribe', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ endpoint: sub.endpoint }) });
      await sub.unsubscribe();
    }
  } catch {}
  form.submit();
});

const mark = () => document.querySelectorAll('.links a').forEach(a => {
  const here = a.pathname === location.pathname && a.hash === location.hash;
  here ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current');
});
addEventListener('hashchange', mark);
mark();
