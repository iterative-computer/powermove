// Sample composition. All times are in seconds.
const base = {
  title: "Make it move.",
  size: 105,
  y: 26,
  ink: "#faf7f4",
  kicker: true,
  orb: 1,
  landing: 3.77,
  date: 50,
  logo: 1,
  tone: "amber",
};
const clip = (x) => Math.min(1, Math.max(0, x)),
  e = (x) => 0.5 - 0.5 * Math.cos(Math.PI * clip(x)),
  pulse = (t, a, b, d = 0.5) => e((t - a) / d) * (1 - e((t - b) / d));
function paint(c, t, s, logo) {
  const W = 1440,
    H = 810;
  c.fillStyle = "#140a03";
  c.fillRect(0, 0, W, H);
  c.save();
  c.translate(
    720 + 75 * Math.sin((t - 6) * 0.6),
    430 + 24 * Math.sin((t - 6) * 0.9),
  );
  c.scale(1.52, 1);
  let g = c.createRadialGradient(0, 0, 0, 0, 0, 530 + 20 * Math.cos(t));
  if (s.tone === "blue") {
    g.addColorStop(0, "#285eac");
    g.addColorStop(1, "#090d17");
  } else if (s.tone === "black") {
    g.addColorStop(0, "#1a1918");
    g.addColorStop(1, "#030302");
  } else {
    g.addColorStop(0, "#873915");
    g.addColorStop(0.43, "#4a1c09");
    g.addColorStop(0.8, "#251006");
    g.addColorStop(1, "#160b03");
  }
  c.fillStyle = g;
  c.fillRect(-1100, -960, 2200, 1900);
  c.restore();
  c.save();
  c.translate(720, 405);
  if (t < 5) {
    const u = t + 4 - s.landing;
    let q = pulse(t, 0.04, 4.36, 0.52),
      r = s.orb * (58 + 100 * e((u - 3.5) / 0.5)) + 480 * e((u - 4) / 0.82);
    c.globalAlpha = q;
    let x = 455 * Math.sin(u * Math.PI * 0.5) * Math.pow(1 - clip(u / 4), 0.72),
      y = 120 - 305 * Math.abs(Math.sin(u * Math.PI * 2)) * (1 - clip(u / 4));
    c.translate(x, y - 120 * e((u - 3.55) / 0.45));
    let a = c.createRadialGradient(-0.33 * r, -0.35 * r, 0, 0, 0, r);
    a.addColorStop(0, "#ffe1a2");
    a.addColorStop(0.47, "#ff8831");
    a.addColorStop(0.92, "#f0580a");
    a.addColorStop(1, "#b33900");
    c.fillStyle = a;
    c.beginPath();
    c.arc(0, 0, r, 0, 2 * Math.PI);
    c.fill();
  }
  c.restore();
  c.save();
  c.translate(720, 405);
  c.textAlign = "center";
  c.textBaseline = "middle";
  let q = pulse(t, 4.32, 10.75, 0.6);
  c.globalAlpha = s.kicker ? q : 0;
  c.fillStyle = "#ff741e";
  c.font = "700 18px Inter";
  c.letterSpacing = "4px";
  c.fillText("DESIGN / MOTION / SYSTEM", 0, -73 - 26 * (1 - q));
  c.letterSpacing = "-4px";
  c.fillStyle = s.ink;
  c.font = "700 " + s.size + "px Inter";
  c.globalAlpha = pulse(t, 4.52, 10.5, 0.63);
  c.fillText(s.title, 0, s.y + 64 * (1 - c.globalAlpha), 1330);
  c.letterSpacing = "1px";
  c.globalAlpha = pulse(t, 8, 10.5, 0.45);
  c.font = "700 " + s.date + "px Inter";
  c.fillStyle = "#ffc396";
  c.fillText("12.18.26", 0, 207);
  c.restore();
  c.save();
  let m = pulse(t, 11.01, 14.39, 0.58);
  c.globalAlpha = m;
  c.translate(720, 394 + 32 * (1 - m));
  c.scale(s.logo, s.logo);
  if (logo && logo.width) c.drawImage(logo, -309, -120, 618, 240);
  c.restore();
}

export { base, clip, paint };
