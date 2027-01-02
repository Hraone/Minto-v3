(async () => {
  const toggle = document.getElementById('push-toggle');
  const test = document.getElementById('push-test');
  const status = document.getElementById('push-status');
  const post = async (url, body) => {
    const res = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    if (!res.ok) throw new Error(res.status);
  };
  if (!('serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window)) {
    toggle.disabled = true;
    status.textContent = 'Not supported in this browser. On iPhone, add Minto to your Home Screen and open it from there.';
    return;
  }
  const reg = await navigator.serviceWorker.register('/sw.js');
  await navigator.serviceWorker.ready;
  const show = on => { toggle.checked = on; test.hidden = !on; };
  show(Notification.permission === 'granted' && !!await reg.pushManager.getSubscription());
  toggle.addEventListener('change', async () => {
    const on = toggle.checked;
    toggle.disabled = true;
    status.textContent = '';
    try {
      if (on) {
        if (await Notification.requestPermission() !== 'granted') throw new Error('denied');
        const { key } = await (await fetch('/push/key')).json();
        const sub = await reg.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: Uint8Array.from(atob(key.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0))
        });
        await post('/push/subscribe', sub.toJSON());
      } else {
        const sub = await reg.pushManager.getSubscription();
        if (sub) {
          await post('/push/unsubscribe', { endpoint: sub.endpoint });
          await sub.unsubscribe();
        }
      }
      show(on);
    } catch {
      show(!on);
      status.textContent = 'Could not change notifications. Check that they are allowed for this site.';
    }
    toggle.disabled = false;
  });
  test.addEventListener('click', async () => {
    try {
      await post('/push/test', {});
      status.textContent = 'Test sent.';
    } catch {
      status.textContent = 'Could not send. Turn notifications off and on again.';
    }
  });
})();
