import hashlib
import sys
import zipfile

import pytest

from mpc2stems import updater


@pytest.mark.skipif(sys.platform == "win32", reason="firmware VM runs on hosts with 9p support")
def test_updater_zip_and_app_reuse_one_runtime(tmp_path, monkeypatch):
    payload = b"example firmware contents"
    monkeypatch.setattr(updater, "UPDATE_SIZE", len(payload))
    monkeypatch.setattr(updater, "UPDATE_SHA256", hashlib.sha256(payload).hexdigest())
    archive = tmp_path / "MPC Updater.zip"
    relative = "MPC Updater.app/Contents/Resources/Update.img"
    with zipfile.ZipFile(archive, "w") as zipped:
        zipped.writestr(relative, payload)
    app_image = tmp_path / relative
    app_image.parent.mkdir(parents=True)
    app_image.write_bytes(payload)

    def fake_build(image, root, target):
        assert image.tell() == len(payload)
        for name in updater.RUNTIME_FILES:
            file = target / name
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"runtime")

    monkeypatch.setattr(updater, "build_runtime", fake_build)
    cache = tmp_path / "cache"
    kit = tmp_path / "kit"
    with pytest.raises(ValueError, match="missing boot kit"):
        updater.prepare(archive, cache, kit)
    kit.mkdir()
    first = updater.prepare(archive, cache, kit)

    def unexpected_call(*args, **kwargs):
        pytest.fail("the cache hit tried to start the runtime builder")

    monkeypatch.setattr(updater, "build_runtime", unexpected_call)
    monkeypatch.setattr(updater.subprocess, "run", unexpected_call)
    assert updater.prepare(archive, cache) == first
    assert updater.prepare(tmp_path / "MPC Updater.app", cache) == first
