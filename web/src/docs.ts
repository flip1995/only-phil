// Links into the only-phil book (docs/), published at /docs on Phil's site.

export const DOCS = "https://onlyphil.philkrones.com/docs/";

/** The round "?" in the top bar: opens the friends' guide. */
export function helpButton(): HTMLAnchorElement {
  const link = document.createElement("a");
  link.className = "button help";
  link.href = `${DOCS}friends/watching`;
  link.target = "_blank";
  link.rel = "noopener";
  link.title = "How this page works";
  link.setAttribute("aria-label", "Help: how this page works");
  link.textContent = "?";
  return link;
}
