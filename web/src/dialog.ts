// Forms in dialogs, for the calendar pages.
import { el } from "./game-lists";

export const button = (label: string, props: Partial<HTMLButtonElement> = {}) => el("button", { type: "button", ...props }, label);

/** Returned by `save`: the dialog stays open. */
export const STAY = Symbol();

/** A form in a dialog; `save` closes it unless it throws or returns `STAY`. */
export function dialog(title: string, fields: Node[], save: () => Promise<unknown>, extra: { label?: string; act: () => Promise<unknown> }[] = [], labels = { save: "Save", cancel: "Cancel" }) {
  const error = el("p", { className: "error" });
  error.setAttribute("role", "alert");
  const cancel = button(labels.cancel);
  const submit = el("button", { type: "submit", className: "primary" }, labels.save);
  const form = el("form", {}, el("h3", {}, title), ...fields, error);
  const box = el("dialog", { className: "dialog-box cal-dialog" }, form);
  const run = async (work: () => Promise<unknown>) => {
    submit.disabled = true;
    error.textContent = "";
    try {
      if ((await work()) !== STAY) box.close();
    } catch (e) {
      error.textContent = (e as Error).message;
    } finally {
      submit.disabled = false;
    }
  };
  const others = extra.map(({ label = "Delete", act }) => {
    const other = button(label, { className: "danger" });
    other.addEventListener("click", () => run(act));
    return other;
  });
  form.append(el("div", { className: "row dialog-actions" }, ...others, cancel, submit));
  cancel.addEventListener("click", () => box.close());
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    // Without a button: nobody pressed it. Password managers send forms that
    // show up after a login.
    if (e.submitter) run(save);
  });
  box.addEventListener("close", () => box.remove());
  document.body.append(box);
  box.showModal();
  return box;
}

export const field = (label: string, input: HTMLElement) => el("label", { className: "cal-field" }, el("span", {}, label), input);
