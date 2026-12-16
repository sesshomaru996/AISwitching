from PIL import Image, ImageDraw
from pathlib import Path

out = Path(__file__).parent
size = 2048
scale = size / 256
p = lambda n: round(n * scale)
mask = Image.new('L', (size, size))
draw = ImageDraw.Draw(mask)
draw.rounded_rectangle((p(8), p(8), p(248), p(248)), radius=p(57), fill=255)
image = Image.new('RGBA', (size, size))
pixels = image.load()
for y in range(size):
    for x in range(size):
        t = (x * 0.32 + y * 0.68) / size
        pixels[x, y] = (round(31 + 43*t), round(111 - 53*t), round(229 - 20*t), 255)
image.putalpha(mask)
draw = ImageDraw.Draw(image)
def stroke(points, color, width):
    points = [(p(x), p(y)) for x, y in points]
    width = p(width)
    draw.line(points, fill=color, width=width, joint='curve')
    r = width / 2
    for x, y in (points[0], points[-1]):
        draw.ellipse((int(x-r), int(y-r), int(x+r), int(y+r)), fill=color)

white = (250, 253, 255, 255)
stroke([(65, 93), (187, 93)], white, 17)
stroke([(163, 69), (187, 93), (163, 117)], white, 17)
stroke([(191, 157), (69, 157)], white, 17)
stroke([(93, 133), (69, 157), (93, 181)], white, 17)
stroke([(116, 207), (140, 207)], (119, 246, 207, 255), 10)
image.save(out / 'aiswitching-master.png', optimize=True)
icons = {}
for px in (16, 24, 32, 48, 64, 128, 256):
    icon = image.resize((px, px), Image.Resampling.LANCZOS)
    icon.save(out / f'aiswitching-{px}.png', optimize=True)
    icons[px] = icon
icons[256].save(out / 'aiswitching.ico', sizes=[(n, n) for n in icons], append_images=list(icons.values()))

# Keep the app recognizable when the tray signals an alert.
draw.ellipse((p(140), p(140), p(254), p(254)), fill=(23, 33, 60, 255))
draw.ellipse((p(150), p(150), p(244), p(244)), fill=(255, 188, 53, 255))
stroke([(197, 172), (197, 199)], (23, 33, 60, 255), 13)
draw.ellipse((p(190), p(211), p(204), p(225)), fill=(23, 33, 60, 255))
image.resize((64, 64), Image.Resampling.LANCZOS).save(out / 'aiswitching-alert.png', optimize=True)
