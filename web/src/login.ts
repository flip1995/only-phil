// Login form and the friend's optional name, shared by the viewer page and
// the Wrapped page.

const NAME_COOKIE = "op_name";
/** Cookies live at most 400 days in browsers. */
const NAME_MAX_AGE = 400 * 24 * 3600;
export const MAX_NAME = 24;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

/** The name this browser uses ("" if none). Only Phil's PC sees it. */
export function getName(): string {
  const entry = document.cookie.split("; ").find((c) => c.startsWith(`${NAME_COOKIE}=`));
  if (!entry) return "";
  try {
    return decodeURIComponent(entry.slice(NAME_COOKIE.length + 1));
  } catch {
    return "";
  }
}

/** Remembers the name for 400 days; an empty name forgets it. */
export function setName(name: string) {
  const value = name.trim().slice(0, MAX_NAME);
  document.cookie = value
    ? `${NAME_COOKIE}=${encodeURIComponent(value)}; Path=/; Max-Age=${NAME_MAX_AGE}; SameSite=Strict`
    : `${NAME_COOKIE}=; Path=/; Max-Age=0; SameSite=Strict`;
}

/** The password form, then `onSuccess`. `notice`: why the friend has to log in (again). */
export function showLogin(app: HTMLElement, onSuccess: () => void, notice = "", button = "Watch") {
  const input = el("input", { type: "password", placeholder: "Password", autofocus: true });
  const name = el("input", {
    type: "text",
    placeholder: "Your name (optional)",
    value: getName(),
    maxLength: MAX_NAME,
    autocomplete: "name",
    title: "Shown to Phil (who is watching) and in the yearly Wrapped. Stays on Phil's PC.",
  });
  const error = el("p", { className: "error" }, notice);
  const form = el(
    "form",
    { className: "login" },
    el("h1", { className: "logo" }, el("img", { src: "/wordmark.svg", alt: "OnlyPhil" })),
    el("p", { className: "hint" }, "Enter the password Phil gave you."),
    input,
    name,
    el("button", { className: "primary", type: "submit" }, button),
    error,
  );
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    const res = await fetch("/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ password: input.value }),
    });
    if (res.ok) {
      setName(name.value);
      onSuccess();
    } else {
      const body = await res.json().catch(() => ({}));
      error.textContent = body.error ?? "Login failed.";
    }
  });
  app.replaceChildren(form);
  input.focus();
}
