# Build transparent joint layers from the guild paintings. Each cell is 340 x 360.
from PIL import Image, ImageDraw


def load(name):
    return Image.open("../../assets/staff/img/" + name + ".webp").convert("RGBA")


def cut(im, points):
    m = Image.new("L", im.size)
    ImageDraw.Draw(m).polygon(points, 255)
    part = Image.new("RGBA", im.size)
    part.paste(im, mask=m)
    im.paste((0, 0, 0, 0), mask=m)
    return part


def save(im, name):
    im.save("assets/" + name + ".webp", lossless=True)


body = load("bluebird-body")
save(body.crop((0, 283, 340, 483)), "plinth")
body = body.crop((0, 0, 340, 360))
save(
    cut(
        body,
        [
            156,
            185,
            320,
            180,
            319,
            284,
            160,
            284,
            164,
            265,
            181,
            262,
            186,
            241,
            178,
            211,
            155,
            211,
        ],
    ),
    "anvil",
)


def extend(im, rect, offset):
    # Carry nearby painted texture behind the edge of each articulated joint.
    x, y, r, b = rect
    mask = Image.new("L", im.size)
    ImageDraw.Draw(mask).ellipse(rect, 255)
    under = Image.new("RGBA", im.size)
    under.paste(im, offset)
    im.paste(Image.alpha_composite(under, im), mask=mask)


def rig(name, im, head, wing, tool, eye, beak):
    arm = cut(im, tool) if tool else load("bluebird-hammer")
    face = cut(im, head)
    if name == "fixer":
        ImageDraw.Draw(arm).polygon(
            [(211, 68), (252, 96), (243, 129), (211, 120)], (0, 0, 0, 0)
        )
    feather = cut(im, wing)
    if name == "artisan":
        extend(im, (83, 100, 185, 161), (0, -41))
        extend(im, (74, 130, 140, 211), (-46, 0))
    else:
        extend(im, (80, 113, 216, 188), (0, -67))
        extend(im, (80, 143, 180, 241), (-54, 0))
        extend(im, (177, 176, 249, 251), (49, 0))
    mouth = cut(face, beak)
    eyes = face.crop(eye)
    # Paint behind moving joints so the sky never shows through a hinge.
    d = ImageDraw.Draw(face)
    d.ellipse(eye, "#fff5df")
    d.polygon(beak, "#ffeaca")
    dx, dy = {
        "artisan": (39, -6),
        "fixer": (42, -9),
        "checker": (68, -6),
        "builder": (61, -5),
    }[name]
    x, y, r, b = eye
    far = face.crop((x + dx, y + dy, r + dx, b + dy))
    d.ellipse((x + dx, y + dy, r + dx, b + dy), "#f9eacc")
    eyes2 = Image.new("RGBA", (100, 50))
    eyes2.paste(eyes)
    eyes2.paste(far, (50, 0))
    eyes = eyes2
    sheet = Image.new("RGBA", (1020, 720))
    for i, p in enumerate([im, face, feather, arm, mouth, eyes]):
        sheet.paste(p.crop((0, 0, 340, 360)), (i % 3 * 340, i // 3 * 360))
    save(sheet, name)


body.paste((0, 0, 0, 0), (0, 284, 340, 360))
rig(
    "artisan",
    body,
    [0, 0, 219, 0, 210, 110, 173, 135, 113, 120, 0, 129],
    [0, 188, 75, 143, 110, 128, 135, 135, 146, 157, 136, 184, 103, 207, 0, 239],
    None,
    (128, 56, 153, 83),
    [154, 81, 167, 63, 195, 73, 180, 80, 182, 99, 165, 96],
)


def bird(role):
    a = load("worker-" + role)
    return a.resize((a.width * 3, 360), Image.Resampling.LANCZOS)


rig(
    "fixer",
    bird("fixer"),
    [0, 0, 250, 0, 232, 99, 198, 168, 132, 151, 0, 170],
    [0, 238, 97, 163, 148, 161, 169, 184, 160, 220, 123, 254, 0, 287],
    [239, 0, 339, 0, 339, 229, 234, 229, 234, 176, 259, 131, 222, 93],
    (150, 76, 175, 106),
    [179, 105, 195, 86, 225, 96, 208, 101, 210, 124, 191, 121],
)
rig(
    "checker",
    bird("checker"),
    [0, 0, 266, 0, 239, 54, 248, 126, 216, 158, 138, 165, 0, 128],
    [0, 214, 82, 160, 112, 155, 129, 174, 123, 208, 103, 233, 0, 296],
    [258, 80, 330, 80, 330, 275, 239, 252, 250, 174],
    (137, 84, 164, 112),
    [174, 110, 184, 95, 206, 103, 197, 132],
)
a = bird("idle").transpose(Image.Transpose.FLIP_LEFT_RIGHT)
rig(
    "builder",
    a,
    [0, 0, 288, 0, 284, 146, 208, 158, 139, 143, 0, 154],
    [76, 201, 103, 164, 139, 170, 160, 194, 220, 210, 183, 249, 130, 254, 87, 236],
    [212, 185, 289, 177, 292, 253, 215, 246],
    (151, 80, 183, 98),
    [182, 104, 201, 87, 226, 100, 218, 121, 199, 122],
)
