"""Adds the lamp glow the app will draw itself, for judging the look. preview.py IN OUT"""
import sys

from PIL import Image, ImageChops, ImageFilter

image = Image.open(sys.argv[1]).convert("RGB")
bright = image.point(lambda v: max(0, v - 215) * 6)
for share, weight in ((0.008, 0.45), (0.03, 0.4), (0.09, 0.42)):
    halo = bright.filter(ImageFilter.GaussianBlur(image.width * share))
    tint = Image.merge("RGB", [c.point(lambda v, k=k: int(v * weight * k)) for c, k in zip(halo.split(), (1, 0.62, 0.3))])
    image = ImageChops.screen(image, tint)
image.save(sys.argv[2])
