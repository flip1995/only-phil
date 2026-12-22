// The login form, shared by the viewer page and the Wrapped page: the viewer
// password Phil gave out, plus (optional) the friend's own account.

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

/** POSTs JSON to the viewer server; throws the server's error text. */
export async function post<T = unknown>(path: string, body: unknown = {}): Promise<T> {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `${res.status} ${res.statusText}`);
  return data as T;
}

/** The password form, then `onSuccess`. `notice`: why the friend has to log in (again). */
export function showLogin(app: HTMLElement, onSuccess: () => void, notice = "", button = "Watch") {
  const input = el("input", { type: "password", placeholder: "Password", autofocus: true });
  const username = el("input", {
    type: "text",
    placeholder: "Account name",
    autocomplete: "username",
    maxLength: 24,
  });
  const accountPassword = el("input", {
    type: "password",
    placeholder: "Account password",
    autocomplete: "current-password",
  });
  const account = el(
    "details",
    { className: "login-account" },
    el("summary", {}, "Log in to your account (optional)"),
    username,
    accountPassword,
    el("p", { className: "hint" }, "No account yet? Create one in the Account menu once you're in."),
  );
  const error = el("p", { className: "error" }, notice);
  const form = el(
    "form",
    { className: "login" },
    el("h1", { className: "logo" }, el("img", { src: "/wordmark.svg", alt: "OnlyPhil" })),
    el("p", { className: "hint" }, "Enter the password Phil gave you."),
    input,
    account,
    el("button", { className: "primary", type: "submit" }, button),
    error,
  );
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    try {
      await post("/api/login", { password: input.value });
      if (username.value.trim()) {
        await post("/api/account/login", { username: username.value, password: accountPassword.value });
      }
      onSuccess();
    } catch (err) {
      error.textContent = (err as Error).message || "Login failed.";
    }
  });
  app.replaceChildren(form);
  input.focus();
}
