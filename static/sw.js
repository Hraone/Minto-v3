self.addEventListener('push', e => {
  const data = e.data ? e.data.json() : { title: 'Minto', body: '' };
  e.waitUntil(self.registration.showNotification(data.title, { body: data.body, icon: '/icon.png' }));
});
self.addEventListener('notificationclick', e => {
  e.notification.close();
  e.waitUntil(clients.openWindow('/profile'));
});
