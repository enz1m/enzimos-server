/** The frame of an app whose logo has no colour of its own. */
const NEUTRAL = "hsl(217 30% 38%)";

/**
 * A logo's main colour from its RGBA pixels, in a lightness that suits a
 * frame around a screenshot in light and dark mode.
 */
export function frameColour(pixels: Uint8ClampedArray): string {
  const hues = Array.from({ length: 24 }, () => ({ weight: 0, r: 0, g: 0, b: 0 }));
  let visible = 0;
  for (let i = 0; i < pixels.length; i += 4) {
    if (pixels[i + 3] < 128) continue;
    visible++;
    const [r, g, b] = [pixels[i], pixels[i + 1], pixels[i + 2]];
    const { h, chroma } = hue(r, g, b);
    if (chroma < 0.12) continue;
    const bin = hues[Math.floor(h / 15) % 24];
    bin.weight += chroma;
    bin.r += r * chroma;
    bin.g += g * chroma;
    bin.b += b * chroma;
  }
  const main = hues.reduce((a, b) => (b.weight > a.weight ? b : a));
  if (main.weight <= visible * 0.02) return NEUTRAL;
  const { h, s, l } = hue(main.r / main.weight, main.g / main.weight, main.b / main.weight);
  const percent = (value: number) => `${Math.round(value * 100)}%`;
  return `hsl(${Math.round(h)} ${percent(Math.min(s, 0.68))} ${percent(Math.min(Math.max(l, 0.34), 0.46))})`;
}

function hue(r: number, g: number, b: number) {
  const max = Math.max(r, g, b) / 255;
  const min = Math.min(r, g, b) / 255;
  const chroma = max - min;
  const l = (max + min) / 2;
  const s = chroma === 0 ? 0 : chroma / (1 - Math.abs(2 * l - 1));
  let h = 0;
  if (chroma > 0) {
    if (max === r / 255) h = (g - b) / 255 / chroma;
    else if (max === g / 255) h = (b - r) / 255 / chroma + 2;
    else h = (r - g) / 255 / chroma + 4;
  }
  return { h: (h * 60 + 360) % 360, s, l, chroma };
}

const SIZE = 48;
const known = new Map<string, Promise<string>>();

/** The frame colour for the logo at `url`. */
export function logoColour(url: string): Promise<string> {
  let colour = known.get(url);
  if (!colour) known.set(url, (colour = read(url).catch(() => NEUTRAL)));
  return colour;
}

async function read(url: string): Promise<string> {
  const image = new Image(SIZE, SIZE);
  image.src = url;
  await image.decode();
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = SIZE;
  const context = canvas.getContext("2d", { willReadFrequently: true })!;
  context.drawImage(image, 0, 0, SIZE, SIZE);
  return frameColour(context.getImageData(0, 0, SIZE, SIZE).data);
}
