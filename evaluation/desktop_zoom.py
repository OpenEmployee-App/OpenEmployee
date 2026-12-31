"""Capture the actual CSS viewport in a Chrome desktop zoom exercise."""

from base64 import b64decode


def emulate(page, session, factor):
    # Match the viewport and density of a 1280 x 900 desktop at this zoom.
    width, height = 1280 // factor, 900 // factor
    session.send("Emulation.setDeviceMetricsOverride", {
        "width": width, "height": height, "deviceScaleFactor": factor, "mobile": False,
    })
    assert page.evaluate("[innerWidth, innerHeight, devicePixelRatio]") == [width, height, factor]


def capture(page, session, path):
    # A Playwright screenshot may reset a CDP override to the original page size.
    size = page.evaluate("[innerWidth, innerHeight, devicePixelRatio]")
    image = session.send("Page.captureScreenshot", {"format": "png"})
    path.write_bytes(b64decode(image["data"]))
    assert page.evaluate("[innerWidth, innerHeight, devicePixelRatio]") == size
