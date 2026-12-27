// Shows notifications, also while the page is closed (src/notifications.ts
// turns them on; only-phil or its Worker sends them). It doesn't touch the
// page's requests.

const two = (n) => String(n).padStart(2, "0");

self.addEventListener("install", () => self.skipWaiting());

self.addEventListener("push", (event) => {
  let data = {};
  try {
    data = event.data.json();
  } catch {
    // Browsers want to see a notification for every message.
  }
  const start = data.at && new Date(data.at * 1000);
  const parts = [start && `Starts at ${two(start.getHours())}:${two(start.getMinutes())}`, data.body];
  event.waitUntil(
    self.registration.showNotification(data.title || "OnlyPhil", {
      body: parts.filter(Boolean).join(" · "),
      icon: "/icon-192.png",
      badge: "/badge.png",
      tag: data.tag,
    }),
  );
});

/** Opens the page, or the tab that has it. */
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((tabs) => {
      const tab = tabs.find((t) => new URL(t.url).pathname === "/");
      return tab ? tab.focus() : self.clients.openWindow("/");
    }),
  );
});
