// only-phil: a page for when the PC is off (optional, Cloudflare Tunnel only).
//
// Runs on the route `stream.example.com/` (the start page only). While the PC
// is on, it passes the page through unchanged. While the PC is off, Cloudflare
// can't reach the tunnel; then this Worker answers with a small page instead
// of Cloudflare's error, with the same link preview (Discord, WhatsApp, …).
// The page reloads itself every 30 seconds, so friends get the real page as
// soon as the PC is back.
//
// Setup: docs/src/options/offline-page.md.

// The link-preview image. Change it if you use your own copy of only-phil.
const PREVIEW_IMAGE =
  "https://raw.githubusercontent.com/flip1995/only-phil/main/web/public/preview.png";

// Where the "?" leads: the friends' guide.
const GUIDE = "https://onlyphil.philkrones.com/docs/friends/watching";

const DESCRIPTION = "Phil is streaming. Come watch. Password required.";

export default {
  async fetch(request) {
    try {
      const response = await fetch(request);
      // 530 = the tunnel is down (error 1033); 502-504 = only-phil isn't answering.
      if (![502, 503, 504, 530].includes(response.status)) return response;
    } catch {
      // Unreachable: show the offline page.
    }
    return new Response(offlinePage(), {
      headers: {
        "content-type": "text/html; charset=utf-8",
        "cache-control": "no-store",
      },
    });
  },
};

function offlinePage() {
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta http-equiv="refresh" content="30" />
    <title>OnlyPhil</title>
    <meta name="description" content="${DESCRIPTION}" />
    <meta name="theme-color" content="#00AFF0" />
    <meta property="og:type" content="website" />
    <meta property="og:site_name" content="OnlyPhil" />
    <meta property="og:title" content="OnlyPhil" />
    <meta property="og:description" content="${DESCRIPTION}" />
    <meta property="og:image" content="${PREVIEW_IMAGE}" />
    <meta property="og:image:width" content="1200" />
    <meta property="og:image:height" content="630" />
    <meta property="og:image:alt" content="OnlyPhil" />
    <meta name="twitter:card" content="summary_large_image" />
    <style>
      body {
        margin: 0;
        min-height: 100vh;
        display: grid;
        place-items: center;
        background: #0f1115;
        color: #e7e9ee;
        font-family: system-ui, sans-serif;
        text-align: center;
      }
      svg { width: min(420px, 80vw); height: auto; }
      h1 { font-size: 1.4em; margin: 28px 0 8px; }
      p { color: #9aa1ae; margin: 0; }
      .help {
        position: fixed; top: 12px; right: 12px; width: 28px; height: 28px;
        border: 1px solid #9aa1ae; border-radius: 50%; line-height: 28px;
        color: inherit; text-decoration: none;
      }
    </style>
  </head>
  <body>
    <a class="help" href="${GUIDE}" title="How this page works" aria-label="Help: how this page works">?</a>
    <main>
      <svg role="img" aria-label="OnlyPhil" xmlns="http://www.w3.org/2000/svg" viewBox="78 88 1963 380"><path fill="#008CCF" fill-rule="evenodd" d="M330 135C410 104 480 95 600 95C665 110 670 250 510 270L395 290L380 150ZM445 160C500 152 560 155 562 195C565 230 515 238 445 240Z"/><path fill="#00AFF0" fill-rule="evenodd" d="M255 95a175 175 0 1 1 0 350a175 175 0 1 1 0-350ZM255 215a55 55 0 1 0 0 110a55 55 0 1 0 0-110Z"/><path fill="#00AFF0" d="M820.1 138.9C752.2 138.9 711.5 186.6 711.5 265.2C711.5 345.6 752.2 391.9 820.1 391.9C888.3 391.9 929 344.2 929 265.2C929 184.9 888.3 138.9 820.1 138.9ZM820.1 180.7C852.4 180.7 869.1 204.3 869.1 265.2C869.1 326.5 852.8 350.2 820.1 350.2C788.7 350.2 771.3 326.5 771.3 265.2C771.3 204.3 788 180.7 820.1 180.7ZM1069.9 195.3C1046.6 195.3 1028.9 205 1013.5 223.5L1009.4 201.2H961.7V386H1016.7V259.7C1026.1 244.4 1036.5 235.7 1048.7 235.7C1059.5 235.7 1066.1 240.9 1066.1 260.4V386H1121.1V251C1121.1 215.8 1101.9 195.3 1069.9 195.3ZM1209.5 391.9C1223 391.9 1234.9 389.1 1242.9 385.7L1232.4 346.7C1230 347.7 1226.9 348.4 1223.4 348.4C1216.8 348.4 1213.6 344.6 1213.6 336.9V121.9L1158.7 127.8V339C1158.7 372.8 1177.5 391.9 1209.5 391.9ZM1426.6 201.2H1369.9L1333.7 350.9L1300.6 201.2H1242.2L1298.6 386H1317.4C1307.3 409.7 1294 420.1 1257.8 424.6L1263.8 463.3C1321.9 460.1 1353.2 433 1367.8 386.3Z"/><path fill="#008CCF" d="M1525.1 144.8H1447.2V386H1504.2V305.6H1530.3C1586 305.6 1625.7 279.5 1625.7 223.5C1625.7 170.6 1587.4 144.8 1525.1 144.8ZM1525.5 264.5H1504.2V185.6H1524.4C1552.6 185.6 1566.9 197.7 1566.9 223.5C1566.9 253.8 1551.2 264.5 1525.5 264.5ZM1762.8 195.3C1740.9 195.3 1724.5 204 1709.5 221V122.2L1654.6 127.8V386H1709.5V259.3C1718.9 244.4 1729.4 235.7 1741.6 235.7C1752 235.7 1759 240.9 1759 260.4V386H1813.9V251C1813.9 215.8 1794.5 195.3 1762.8 195.3ZM1881.1 103.8C1862.3 103.8 1848.7 117.3 1848.7 135.1C1848.7 152.8 1862.3 166.4 1881.1 166.4C1900.6 166.4 1913.8 152.8 1913.8 135.1C1913.8 117.3 1900.6 103.8 1881.1 103.8ZM1909 201.2H1854V386H1909ZM1999.8 391.9C2013.4 391.9 2025.2 389.1 2033.2 385.7L2022.7 346.7C2020.3 347.7 2017.2 348.4 2013.7 348.4C2007.1 348.4 2004 344.6 2004 336.9V121.9L1949 127.8V339C1949 372.8 1967.8 391.9 1999.8 391.9Z"/></svg>
      <h1>Phil's PC is off right now.</h1>
      <p>This page checks again every 30 seconds and opens the stream when Phil is back.</p>
    </main>
  </body>
</html>`;
}
