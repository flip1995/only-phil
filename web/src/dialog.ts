// Forms in dialogs, for the calendar pages.
import { el } from "./game-lists";

export const button = (label: string, props: Partial<HTMLButtonElement> = {}) => el("button", { type: "button", ...props }, label);

/** A form in a dialog; `save` closes it unless it throws. */
export function dialog(title: string, fields: Node[], save: () => Promise<unknown>, extra: { label?: string; act: () => Promise<unknown> }[] = [], saveLabel = "Save") {
  const error = el("p", { className: "error" });
  error.setAttribute("role", "alert");
  const cancel = button("Cancel");
  const submit = el("button", { type: "submit", className: "primary" }, saveLabel);
  const form = el("form", {}, el("h3", {}, title), ...fields, error);
  const box = el("dialog", { className: "dialog-box cal-dialog" }, form);
  const run = async (work: () => Promise<unknown>) => {
    submit.disabled = true;
    error.textContent = "";
    try {
      await work();
      box.close();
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
    run(save);
  });
  box.addEventListener("close", () => box.remove());
  document.body.append(box);
  box.showModal();
  return box;
}

export const field = (label: string, input: HTMLElement) => el("label", { className: "cal-field" }, el("span", {}, label), input);
