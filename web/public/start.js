// Loads the page again when one of its files never arrived. Without this, a
// single lost file leaves the window empty. Once the app runs, only a missing
// style sheet is asked for again. It stands alone because it has to work when
// the other files don't.
(() => {
  const PAUSES = [3, 10, 30]; // seconds before each new try
  const LATE = 30;
  const KEY = "enzimos-start-tries";
  const TEXTS = {
    en: ["The server is not answering.", "If you just started the server, wait a moment. Check that you’re on the same network and try again.", "Try again"],
    bn: ["সার্ভার উত্তর দিচ্ছে না।", "সার্ভারটি সদ্য চালু হলে একটু অপেক্ষা করুন। একই নেটওয়ার্কে আছেন কি না দেখে আবার চেষ্টা করুন।", "আবার চেষ্টা করুন"],
    hi: ["सर्वर जवाब नहीं दे रहा है.", "अगर अभी सर्वर शुरू किया है तो थोड़ा रुकें। जाँचें कि आप उसी नेटवर्क पर हैं और फिर कोशिश करें।", "फिर कोशिश करें"],
    id: ["Server tidak menjawab.", "Jika server baru dinyalakan, tunggu sebentar. Pastikan Anda berada di jaringan yang sama lalu coba lagi.", "Coba lagi"],
    ja: ["サーバーが応答していません。", "サーバーを起動した直後は少しお待ちください。同じネットワークに接続していることを確認し、もう一度お試しください。", "再試行"],
    ru: ["Сервер не отвечает.", "Если сервер только что запущен, немного подождите. Убедитесь, что вы в той же сети, и повторите попытку.", "Повторить"],
    zh: ["服务器没有应答。", "如果服务器刚刚启动，请稍等片刻。确认已连接到同一网络，然后重试。", "重试"],
  };
  const app = document.getElementById("app");
  const styles = [...document.querySelectorAll("link[rel=stylesheet]")];
  // A failed sheet can be absent, empty or refuse to be read.
  const missing = () =>
    styles.filter((link) => {
      try {
        return !link.sheet.cssRules.length;
      } catch {
        return true;
      }
    });
  // The app can run while the browser still waits for a style sheet and draws nothing.
  const running = () => app.childElementCount > 0;
  const started = () => running() && !missing().length;
  // Without storage there is no count, so there are no tries by itself either.
  const tries = () => {
    try {
      return Number(sessionStorage.getItem(KEY)) || 0;
    } catch {
      return PAUSES.length;
    }
  };
  const count = (n) => {
    try {
      if (n) sessionStorage.setItem(KEY, String(n));
      else sessionStorage.removeItem(KEY);
      return true;
    } catch {
      return false;
    }
  };
  let note, planned;
  let asked = 0; // times the missing style sheets were asked for
  let awaited = 0; // answers still to come

  function language() {
    let saved;
    try {
      saved = localStorage.getItem("enzimos-locale");
    } catch {}
    for (const tag of [saved, ...(navigator.languages ?? [])]) {
      const short = tag?.toLowerCase().split("-")[0];
      if (short && Object.hasOwn(TEXTS, short)) return short;
    }
    return "en";
  }

  function tell() {
    if (note || running()) return;
    const lang = language();
    const [title, hint, again] = TEXTS[lang];
    note = document.createElement("main");
    note.lang = lang;
    note.style.cssText = "max-width:26rem;margin:20vh auto 0;padding:0 1.5rem;font:1rem/1.5 system-ui,sans-serif;text-align:center";
    const add = (tag, text) => {
      const element = document.createElement(tag);
      element.textContent = text;
      note.append(element);
      return element;
    };
    add("h1", title).style.cssText = "font-size:1.25rem";
    add("p", hint);
    const button = add("button", again);
    button.style.cssText = "font:inherit;padding:.5rem 1.25rem";
    button.onclick = () => {
      count(0);
      location.reload();
    };
    // Nothing is drawn while a style sheet is on its way.
    for (const link of missing()) link.remove();
    app.hidden = true;
    document.body.append(note);
  }

  function restyle() {
    const answered = () => {
      if (--awaited) return;
      settle();
      again();
    };
    asked++;
    for (const old of missing()) {
      const link = old.cloneNode();
      awaited++;
      // The old one may still be on its way.
      link.onload = () => {
        styles[styles.indexOf(old)] = link;
        old.remove();
        answered();
      };
      link.onerror = () => {
        link.remove();
        answered();
      };
      old.after(link);
    }
  }

  function again() {
    if (planned || awaited || started()) return;
    const n = running() ? Math.min(asked, PAUSES.length - 1) : tries();
    if (n >= PAUSES.length) return tell();
    planned = setTimeout(() => {
      planned = undefined;
      if (started()) return;
      if (running()) restyle();
      else if (count(n + 1)) location.reload();
      else tell();
    }, PAUSES[n] * 1000);
  }

  const seen = new MutationObserver(settle);
  function settle() {
    if (!started()) {
      if (!note || !running()) return;
      note.remove();
      note = undefined;
      app.hidden = false;
      return again();
    }
    seen.disconnect();
    clearTimeout(planned);
    clearTimeout(late);
    note?.remove();
    app.hidden = false;
    count(0);
  }
  seen.observe(app, { childList: true });
  for (const link of styles) link.addEventListener("load", settle);
  // The page's own start, not a second one. It fails when any of its files does.
  import(document.querySelector("script[type=module]").src).catch(again);
  addEventListener("load", () => missing().length && again());
  // A slow line may still be loading the app, so only a missing style sheet starts over.
  const late = setTimeout(() => (missing().length ? again() : tell()), LATE * 1000);
  settle();
})();
