// The field for a category: what a stream or an own calendar entry is. The
// leagues are categories by themselves; Phil can type others.
import { el } from "./game-lists";

/** `own`: typed by Phil, not a league. */
export type Category = { name: string; own: boolean };

export type Categories = {
  /** In the order to show: what's planned about now first. */
  list: () => Category[];
  forget: (name: string) => Promise<unknown>;
};

/**
 * A text field with a dropdown (▾) of the categories: click the arrow or the
 * field to see them all, type to filter, arrow keys + Enter or a click to
 * pick; × takes one of Phil's own off the list. Built by hand: the browser's
 * own <datalist> shows no dropdown in Firefox. `onPick` runs after a category
 * was picked from the list.
 */
export function categoryCombo(input: HTMLInputElement, categories: Categories, onPick = () => {}): HTMLElement {
  input.autocomplete = "off";
  const list = el("ul", { className: "combo-list", hidden: true });
  const toggle = el("button", { type: "button", className: "combo-toggle", title: "All categories", tabIndex: -1 }, "▾");
  let items: HTMLLIElement[] = [];
  let active = -1;
  const highlight = (i: number) => {
    active = i;
    items.forEach((li, n) => li.classList.toggle("active", n === i));
    items[i]?.scrollIntoView({ block: "nearest" });
  };
  const pick = (name: string) => {
    input.value = name;
    close();
    onPick();
  };
  const open = (all: boolean) => {
    const text = input.value.trim().toLowerCase();
    const known = categories.list();
    const shown = all || !text ? known : known.filter((c) => c.name.toLowerCase().includes(text));
    items = shown.map(({ name, own }) => {
      const li = el("li", {}, el("span", {}, name));
      li.dataset.name = name;
      if (own) {
        const forget = el("button", { type: "button", className: "combo-forget", title: `Take "${name}" off the list`, tabIndex: -1 }, "×");
        forget.addEventListener("mousedown", (e) => {
          e.preventDefault();
          e.stopPropagation();
          categories.forget(name).then(() => list.hidden || open(all), () => {});
        });
        li.append(forget);
      }
      // mousedown, not click: runs before the field loses focus.
      li.addEventListener("mousedown", (e) => {
        e.preventDefault();
        pick(name);
      });
      return li;
    });
    list.replaceChildren(
      ...(items.length
        ? items
        : [el("li", { className: "combo-empty" }, text ? "New category." : "No categories yet: type one.")]),
    );
    list.hidden = false;
    place();
    highlight(-1);
    addEventListener("scroll", place, true);
    addEventListener("resize", place);
  };
  /** Over everything else, so a dialog around it doesn't cut it off: below
   * the field, or above it where there is more room. */
  const place = () => {
    if (!input.isConnected) return close();
    const { left, top, bottom, width } = input.getBoundingClientRect();
    const [above, below] = [top - 12, innerHeight - bottom - 12];
    const up = below < 160 && above > below;
    Object.assign(list.style, {
      left: `${left}px`,
      width: `${width}px`,
      top: up ? "auto" : `${bottom + 4}px`,
      bottom: up ? `${innerHeight - top + 4}px` : "auto",
      maxHeight: `${Math.min(220, up ? above : below)}px`,
    });
  };
  const close = () => {
    list.hidden = true;
    removeEventListener("scroll", place, true);
    removeEventListener("resize", place);
    active = -1;
  };
  // Its scroll bar must not take the focus: that would close it.
  list.addEventListener("mousedown", (e) => e.preventDefault());
  toggle.addEventListener("mousedown", (e) => {
    e.preventDefault();
    if (list.hidden) {
      input.focus();
      open(true);
    } else close();
  });
  input.addEventListener("focus", () => open(true));
  input.addEventListener("input", () => open(false));
  input.addEventListener("blur", close);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (list.hidden) open(true);
      const n = items.length;
      if (n) highlight(e.key === "ArrowDown" ? (active + 1) % n : (active - 1 + n) % n);
    } else if (e.key === "Enter" && !list.hidden && active >= 0) {
      e.preventDefault();
      e.stopImmediatePropagation();
      pick(items[active].dataset.name ?? "");
    } else if (e.key === "Escape" && !list.hidden) {
      // Closes the list only, not the dialog around it.
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      close();
    }
  });
  return el("div", { className: "combo" }, input, toggle, list);
}
