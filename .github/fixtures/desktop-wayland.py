"""Build and run a headless layer-shell server for the desktop Release build."""

import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import tempfile


def output(*args):
    return subprocess.check_output(args, text=True)


def main():
    metadata = json.loads(output(
        "cargo", "metadata", "--locked", "--features", "desktop", "--format-version", "1",
    ))
    crates = {p["name"]: Path(p["manifest_path"]).parent for p in metadata["packages"]}
    layer = crates["wayland-protocols-wlr"] / "wlr-protocols/unstable/wlr-layer-shell-unstable-v1.xml"
    xdg = crates["wayland-protocols"] / "protocols/stable/xdg-shell/xdg-shell.xml"
    source = Path(__file__).with_suffix(".c").resolve()
    binary = Path(metadata["target_directory"]) / "release/aye"
    with tempfile.TemporaryDirectory(prefix="aye-wl-", dir="/tmp") as directory:
        runtime = Path(directory)
        header = runtime / "layer-shell-server.h"
        layer_code = runtime / "layer-shell.c"
        xdg_code = runtime / "xdg-shell.c"
        for mode, xml, target in (
            ("server-header", layer, header),
            ("private-code", layer, layer_code),
            ("private-code", xdg, xdg_code),
        ):
            subprocess.run(["wayland-scanner", mode, xml, target], check=True)
        flags = shlex.split(output("pkg-config", "--cflags", "--libs", "wayland-server"))
        server = runtime / "server"
        subprocess.run(
            ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", directory,
             source, layer_code, xdg_code, *flags, "-o", server],
            check=True,
        )
        env = dict(os.environ, XDG_RUNTIME_DIR=directory, WAYLAND_DISPLAY="aye-test",
                   OLLAMA_HOST="127.0.0.1:1", DOCKER_HOST="unix:///not-an-aye-test-socket")
        with subprocess.Popen([server], env=env, text=True, stdout=subprocess.PIPE) as fixture:
            try:
                assert select.select([fixture.stdout], [], [], 5)[0], "fixture did not become ready"
                assert fixture.stdout.readline().strip() == "ready", "fixture failed to start"
                subprocess.run([binary, "desktop", "--backend", "wayland"], env=env,
                               timeout=12, check=True)
                assert fixture.wait(timeout=5) == 0, "fixture did not observe a clean close"
            finally:
                if fixture.poll() is None:
                    fixture.terminate()
                    fixture.wait(timeout=5)
    print("Layer, empty input region, ARGB pixels, resize, 2× scale and shutdown verified.")


if __name__ == "__main__":
    main()
