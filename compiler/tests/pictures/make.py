"""Makes the pictures here. All show the same: red, green, blue and yellow
quarters, 64 by 48 points. Needs Pillow and ImageMagick."""
import pathlib
import subprocess

from PIL import Image

here = pathlib.Path(__file__).parent
one = Image.new("RGB", (64, 48), (200, 40, 40))
one.paste((40, 160, 40), (32, 0, 64, 24))
one.paste((40, 40, 200), (0, 24, 32, 48))
one.paste((220, 200, 40), (32, 24, 64, 48))
one.save(here / "colors.png")
one.convert("RGBA").save(here / "alpha.png")
one.quantize(8).save(here / "palette.png")
one.quantize(8).save(here / "palette.gif")
one.save(here / "photo.jpg", quality=95, subsampling=0)
one.save(here / "progressive.jpg", quality=95, subsampling=0, progressive=True)
one.save(here / "colors.webp", lossless=True)
# As if the camera had been held sideways: turned by the viewer, it is right.
exif = Image.Exif()
exif[0x112] = 6
one.transpose(Image.Transpose.ROTATE_90).save(here / "turned.jpg", quality=95, subsampling=0, exif=exif)
for name, more in (("woven.png", ["-interlace", "PNG"]), ("deep.png", ["-depth", "16", "-define", "png:bit-depth=16"]), ("woven.gif", ["-interlace", "GIF"]), ("colors.six", [])):
    to = f"sixel:{here / name}" if name.endswith("six") else str(here / name)
    subprocess.run(["magick", str(here / "colors.png"), *more, to], check=True)
