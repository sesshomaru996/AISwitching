from PIL import Image, ImageDraw
from pathlib import Path

out = Path(__file__).parent
size = 2048
web = out.parents[1] / 'src/remote/web'
image = Image.new('RGBA', (size, size))
draw = ImageDraw.Draw(image)
p = lambda n: round(n * size / 100)

# Sample the rounded apex of the SVG quadratic curve.
curve = [(39 + 6*t + 4*t*t, 11 - 12*t + 6*t*t) for t in (i / 32 for i in range(33))]
left = [(2, 90), *curve, (60, 5), (68, 23), (37, 90)]
right = [(57, 58), (72, 31), (99, 90), (72, 90)]
for points, color in [(left, '#5844ce'), (right, '#e65b31')]:
    draw.polygon([(p(x), p(y)) for x, y in points], fill=color)

for px in (192, 512):
    image.resize((px, px), Image.Resampling.LANCZOS).save(web / f'icon-{px}.png')

image.save(out / 'aiswitching-master.png', optimize=True)
icons = {}
for px in (16, 24, 32, 48, 64, 128, 256):
    icon = image.resize((px, px), Image.Resampling.LANCZOS)
    icon.save(out / f'aiswitching-{px}.png', optimize=True)
    icons[px] = icon
icons[256].save(out / 'aiswitching.ico', sizes=[(n, n) for n in icons], append_images=list(icons.values()))

# Keep the app recognizable when the tray signals an alert.
draw.ellipse((p(53), p(52), p(103), p(102)), fill=(0, 0, 0, 0))
draw.ellipse((p(61), p(60), p(95), p(94)), fill='#fa493b')
image.resize((64, 64), Image.Resampling.LANCZOS).save(out / 'aiswitching-alert.png', optimize=True)
