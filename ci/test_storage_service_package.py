"""Exercise actual service archive metadata for every install identity, without an NDK."""
import os
import subprocess
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

import mkipk


class StorageServicePackage(unittest.TestCase):
    def stage_app(self, data, app):
        appdir = data / "usr/palm/applications" / app["id"]
        appdir.mkdir(parents=True)
        (appdir / "appinfo.json").write_text(json.dumps({**app, "requiredPermissions": mkipk.STORAGE_PERMISSIONS}))

    def test_built_helper_packages_for_every_flavor_when_available(self):
        repo = Path(__file__).resolve().parent.parent
        if not all((repo / "pkg" / name).is_file() for name, _ in mkipk.SERVICES.values()):
            self.skipTest("cross-built services not available")
        for flav in mkipk.flavor.FLAVORS:
            with self.subTest(flavor=flav), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                app = mkipk.flavor.appinfo_for(flav)
                self.assertEqual(app["requiredPermissions"], ["database.operation", "securitykey.operation"])
                data = root / "data"
                self.stage_app(data, app)
                mkipk.stage_services(repo, data, app)
                mkipk.write_packageinfo(data, app)
                mkipk.write_targz(root / "data.tar.gz", data, "")
                self.assertEqual(mkipk.service_archive_errors((root / "data.tar.gz").read_bytes(), app["id"]), [])

    def test_every_flavor_has_private_native_service_and_no_writable_state(self):
        for flav in mkipk.flavor.FLAVORS:
            app_id = mkipk.flavor.app_id(flav)
            with self.subTest(app_id=app_id), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "pkg").mkdir()
                for name, _ in mkipk.SERVICES.values():
                    (root / "pkg" / name).write_bytes(b"\x7fELF\x01\x01" + bytes(12) + b"\x28\x00")
                app = {"id": app_id, "title": "PlxNative", "vendor": "PlxNative", "version": "0.6.6"}
                data = root / "data"
                self.stage_app(data, app)
                mkipk.stage_services(root, data, app)
                mkipk.write_packageinfo(data, app)
                archive = root / "data.tar.gz"
                mkipk.write_targz(archive, data, "")
                self.assertEqual(mkipk.service_archive_errors(archive.read_bytes(), app_id), [])
                first = archive.read_bytes()
                mkipk.write_targz(archive, data, "")
                self.assertEqual(first, archive.read_bytes())
                with tarfile.open(fileobj=io.BytesIO(archive.read_bytes()), mode="r:gz") as tf:
                    for name in (app_id + ".storage", app_id + ".connect"):
                        service = json.load(tf.extractfile(f"usr/palm/services/{name}/services.json"))
                        self.assertEqual(service["services"], [{"name": name, "commands": []}])
                    package = json.load(tf.extractfile(f"usr/palm/packages/{app_id}/packageinfo.json"))
                    self.assertEqual(package["services"], [app_id + ".storage", app_id + ".connect"])
                    self.assertEqual(package["requiredPermissions"], ["database.operation", "securitykey.operation"])
                    application = json.load(tf.extractfile(f"usr/palm/applications/{app_id}/appinfo.json"))
                    self.assertEqual(application["requiredPermissions"], package["requiredPermissions"])
                    self.assertFalse(any("/state" in m.name for m in tf.getmembers()))
                    helpers = ["/" + m.name for m in tf.getmembers()
                               if m.name.endswith("/nativejelly-storage")]
                    self.assertEqual(len(helpers), 1)
                    # Execute the real Rust path validator, not a Python copy of its allowlist.
                    result = subprocess.run(
                        ["cargo", "+" + (os.environ.get("RUST_NIGHTLY") or "nightly"), "test", "--manifest-path",
                         str(Path(__file__).resolve().parent.parent / "rust-modules/Cargo.toml"),
                         "-p", "nativejelly-storage", "--bin", "nativejelly-storage", "runtime::tests::packaged_app_identity",
                         "--", "--exact"],
                        env={**os.environ, "CARGO_INCREMENTAL": "0",
                             "PATH": str(Path.home() / ".cargo" / "bin") + os.pathsep + os.environ.get("PATH", ""),
                             "NJ_TEST_PACKAGED_HELPERS": "\n".join(helpers)},
                        capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn("test result: ok. 1 passed;", result.stdout)

    def test_archive_checker_rejects_obsolete_state_and_foreign_service(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "usr/palm/applications/com.sostk.nativejelly/state").mkdir(parents=True)
            foreign = root / "usr/palm/services/com.sostk.nativejelly.debug.storage"
            foreign.mkdir(parents=True)
            (foreign / "auth.json").write_text('{"token":"synthetic-fixture"}')
            archive = root.parent / (root.name + ".tar.gz")
            try:
                mkipk.write_targz(archive, root, "")
                errors = mkipk.service_archive_errors(archive.read_bytes(), "com.sostk.nativejelly")
                self.assertIn("obsolete writable app state is forbidden", errors)
                self.assertIn("runtime credentials or rendezvous files must not be packaged", errors)
                self.assertIn("service payload must contain exactly this flavor's descriptors and programs", errors)
            finally:
                archive.unlink(missing_ok=True)

    def test_archive_checker_rejects_private_session_records(self):
        for name in ("session.json", "consent.json"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                data = root / "data/usr/palm/applications/com.sostk.nativejelly"
                data.mkdir(parents=True)
                (data / name).write_text("{}")
                archive = root / "data.tar.gz"
                mkipk.write_targz(archive, root / "data", "")
                errors = mkipk.service_archive_errors(archive.read_bytes(), "com.sostk.nativejelly")
                self.assertIn("runtime credentials or rendezvous files must not be packaged", errors)

    def test_missing_helper_is_a_build_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit):
                mkipk.stage_services(Path(tmp), Path(tmp) / "data", {"id": "com.sostk.nativejelly"})


if __name__ == "__main__":
    unittest.main()
