// Portada: del icono salen corrientes de luz (curvas) hacia cada plataforma,
// con partículas que las recorren. Cuando la primera partícula llega a un
// destino, ese destino se pone «en directo».
//
// Va a 60 fps como mucho, sólo mientras la portada se ve y la pestaña está
// activa. Con «reducir movimiento» se dibuja un único fotograma.

(() => {
  const hero = document.querySelector("[data-streams]");
  const canvas = hero?.querySelector("canvas");
  const ctx = canvas?.getContext("2d");
  if (!ctx) return;

  const art = hero.querySelector(".hero-art");
  const node = hero.querySelector(".source-node img");
  const list = hero.querySelector(".receivers");
  const receivers = [...hero.querySelectorAll("[data-receiver]")].map((el) => ({
    el,
    at: Number(el.dataset.at), // posición en el arco, de 0 (arriba) a 1 (abajo)
    live: false,
    hitUntil: 0,
    curve: null,
    particles: [],
  }));
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;

  const COLORS = ["#22d3ee", "#5bb8f5", "#7c5cff", "#c84ad9", "#ff2e6c"];
  const START = 0.6; // segundos hasta que sale la primera partícula
  const PERIOD = 1.9; // segundos entre partículas de una misma corriente
  const TRAVEL = 1.6; // segundos que tarda una partícula en llegar
  const HEADER = 68;

  let dpr = 1;
  let W = 0;
  let H = 0;
  let origin = { x: 0, y: 0 };

  const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
  const ease = (t) => 1 - Math.pow(1 - t, 3);

  // Curva cúbica: del icono sale horizontal, y entra horizontal en el destino.
  function bezier(c, t) {
    const u = 1 - t;
    return {
      x: u * u * u * c.x0 + 3 * u * u * t * c.x1 + 3 * u * t * t * c.x2 + t * t * t * c.x3,
      y: u * u * u * c.y0 + 3 * u * u * t * c.y1 + 3 * u * t * t * c.y2 + t * t * t * c.y3,
    };
  }

  function layout() {
    const r = hero.getBoundingClientRect();
    W = r.width;
    H = r.height;
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(W * dpr);
    canvas.height = Math.round(H * dpr);

    const nr = node.getBoundingClientRect();
    origin = { x: nr.left - r.left + nr.width / 2, y: nr.top - r.top + nr.height / 2 };

    // Los destinos, en un arco a la derecha del icono (o repartidos alrededor
    // cuando la ilustración es estrecha, en móvil).
    const ar = art.getBoundingClientRect();
    const narrow = ar.width < 520;
    const tile = narrow ? 46 : 52;
    hero.style.setProperty("--tile", `${tile}px`);
    const ax = ar.left - r.left;
    const ay = ar.top - r.top;
    const radius = narrow ? Math.min(ar.width, ar.height) * 0.42 : Math.min(ar.width * 0.44, ar.height * 0.5);
    receivers.forEach((rx, i) => {
      let x;
      let y;
      if (narrow) {
        // Alrededor del icono, empezando arriba y en el sentido de las agujas del reloj.
        const a = -Math.PI / 2 + (i / receivers.length) * Math.PI * 2;
        x = origin.x + Math.cos(a) * radius;
        y = origin.y + Math.sin(a) * radius;
      } else {
        const a = -Math.PI * 0.42 + rx.at * Math.PI * 0.84;
        x = origin.x + Math.cos(a) * radius * 1.0;
        y = origin.y + Math.sin(a) * radius;
      }
      x = clamp(x, ax + 40, ax + ar.width - 40);
      y = clamp(y, ay + 36, ay + ar.height - 36);
      // La lista está dentro de la ilustración: sus coordenadas son relativas a ella.
      rx.el.style.left = `${x - ax}px`;
      rx.el.style.top = `${y - ay}px`;
      const dx = x - origin.x;
      const bend = narrow ? 0.35 : 0.55;
      rx.curve = {
        x0: origin.x,
        y0: origin.y,
        x1: origin.x + dx * bend,
        y1: origin.y,
        x2: x - dx * bend,
        y2: y,
        x3: x,
        y3: y,
        color: COLORS[i % COLORS.length],
        phase: i * 0.23,
      };
    });
    list.classList.add("placed");
  }

  function drawCurve(c, alpha, width) {
    ctx.strokeStyle = c.color;
    ctx.globalAlpha = alpha;
    ctx.lineWidth = width;
    ctx.beginPath();
    ctx.moveTo(c.x0, c.y0);
    ctx.bezierCurveTo(c.x1, c.y1, c.x2, c.y2, c.x3, c.y3);
    ctx.stroke();
  }

  function draw(t) {
    if (!canvas.width || !canvas.height) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);
    ctx.lineCap = "round";

    for (const rx of receivers) {
      const c = rx.curve;
      if (!c) continue;
      // La corriente: una línea tenue, y encima una más viva que se enciende al
      // llegar la primera partícula.
      drawCurve(c, 0.12, 1.5);
      if (rx.live) drawCurve(c, 0.32, 1.5);

      // Partículas: una cabeza brillante con estela.
      if (t < START) continue;
      const local = t - START - c.phase;
      if (local < 0) continue;
      const first = Math.max(0, Math.floor((local - TRAVEL) / PERIOD));
      for (let k = first; k * PERIOD <= local; k++) {
        const p = (local - k * PERIOD) / TRAVEL;
        if (p > 1) continue;
        const head = ease(p);
        ctx.globalAlpha = 1;
        ctx.strokeStyle = c.color;
        ctx.lineWidth = 3;
        ctx.beginPath();
        const steps = 14;
        for (let s = 0; s <= steps; s++) {
          const q = clamp(head - (s / steps) * 0.12, 0, 1);
          const pt = bezier(c, q);
          if (s === 0) ctx.moveTo(pt.x, pt.y);
          else ctx.lineTo(pt.x, pt.y);
        }
        ctx.globalAlpha = 0.55;
        ctx.stroke();
        const hp = bezier(c, head);
        ctx.globalAlpha = 1;
        ctx.fillStyle = "#ffffff";
        ctx.shadowColor = c.color;
        ctx.shadowBlur = 14;
        ctx.beginPath();
        ctx.arc(hp.x, hp.y, 3, 0, Math.PI * 2);
        ctx.fill();
        ctx.shadowBlur = 0;
      }
    }

    // El halo del icono late con cada partícula que sale.
    const pulse = t >= START ? Math.exp(-((t - START) % PERIOD) * 2.2) : 0;
    const gr = 90;
    const g = ctx.createRadialGradient(origin.x, origin.y, 10, origin.x, origin.y, gr);
    g.addColorStop(0, `rgba(124, 92, 255, ${0.18 + 0.3 * pulse})`);
    g.addColorStop(1, "rgba(124, 92, 255, 0)");
    ctx.globalAlpha = 1;
    ctx.fillStyle = g;
    ctx.fillRect(origin.x - gr, origin.y - gr, gr * 2, gr * 2);
  }

  function goLive(rx) {
    if (rx.live) return;
    rx.live = true;
    rx.el.classList.add("live");
  }

  // Reloj propio: se para con la animación y sigue donde estaba.
  let clock = 0;
  let lastFrame = 0;
  let raf = 0;
  let onScreen = true;

  function tick(now) {
    raf = requestAnimationFrame(tick);
    const prev = clock;
    clock += lastFrame ? Math.min(0.1, (now - lastFrame) / 1000) : 0;
    lastFrame = now;

    for (const rx of receivers) {
      const c = rx.curve;
      if (!c) continue;
      // La primera partícula llega en START + fase + TRAVEL; cada siguiente, PERIOD después.
      const arrive = START + c.phase + TRAVEL;
      for (let k = 0; ; k++) {
        const at = arrive + k * PERIOD;
        if (at > clock) break;
        if (at > prev) {
          goLive(rx);
          rx.el.classList.add("hit");
          rx.hitUntil = clock + 0.35;
        }
      }
      if (rx.hitUntil && clock > rx.hitUntil) {
        rx.hitUntil = 0;
        rx.el.classList.remove("hit");
      }
    }
    draw(clock);
  }

  function run() {
    if (raf || still || !onScreen || document.hidden) return;
    lastFrame = 0;
    raf = requestAnimationFrame(tick);
  }

  function stop() {
    cancelAnimationFrame(raf);
    raf = 0;
  }

  // Un fotograma quieto: todos en directo y partículas a medio camino.
  const STILL_T = START + TRAVEL + PERIOD * 2.4;

  let pending = 0;
  function relayout() {
    if (pending) return;
    pending = requestAnimationFrame(() => {
      pending = 0;
      layout();
      draw(still ? STILL_T : clock);
    });
  }

  layout();
  if (still) {
    receivers.forEach(goLive);
    draw(STILL_T);
  } else {
    run();
  }

  addEventListener("resize", relayout);
  document.addEventListener("langchange", relayout);
  if (document.fonts?.ready) document.fonts.ready.then(relayout);
  document.addEventListener("visibilitychange", () => (document.hidden ? stop() : run()));
  if ("IntersectionObserver" in window) {
    new IntersectionObserver(
      ([entry]) => {
        onScreen = entry.isIntersecting;
        onScreen ? run() : stop();
      },
      { threshold: 0.05 },
    ).observe(hero);
  }
})();
