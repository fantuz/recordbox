"""Keep the Linux accessibility and application D-Bus paths in the shipped lockfile."""
from pathlib import Path
import tomllib
import unittest


APP = Path(__file__).resolve().parents[1] / "app"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


class LinuxDbusTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = tomllib.loads((APP / "Cargo.toml").read_text(encoding="utf-8"))
        cls.packages = tomllib.loads((APP / "Cargo.lock").read_text(encoding="utf-8"))["package"]

    def package(self, name):
        matches = [p for p in self.packages if p["name"] == name]
        self.assertEqual(len(matches), 1, f"Expected one {name} in app/Cargo.lock")
        return matches[0]

    def test_accesskit_stays_enabled_through_the_unix_adapters(self):
        eframe = self.manifest["dependencies"]["eframe"]
        if isinstance(eframe, dict):
            self.assertFalse(eframe.get("optional", False))
            self.assertTrue(eframe.get("default-features", True) or "accesskit" in eframe.get("features", []),
                            "Keep eframe's AccessKit support enabled on Linux")
        chain = ["recordbox", "eframe", "egui-winit", "accesskit_winit", "accesskit_unix",
                 "accesskit_atspi_common", "atspi-common", "zbus-lockstep", "zbus_xml"]
        for parent, child in zip(chain, chain[1:]):
            deps = self.package(parent)["dependencies"]
            self.assertIn(child, [d.split()[0] for d in deps], f"{parent} must still use {child}")
        self.assertIn("atspi", self.package("accesskit_unix")["dependencies"])
        self.assertRegex(self.package("atspi")["version"], r"^0\.25\.")
        self.assertIn("zvariant", self.package("accesskit_atspi_common")["dependencies"])
        for name in ("accesskit_unix", "accesskit_atspi_common"):
            self.assertEqual(self.manifest["patch"]["crates-io"][name]["path"], f"vendor/{name}")
            self.assertNotIn("source", self.package(name), f"{name} must resolve to the local adapter")

    def test_dbus_uses_patched_registry_versions_on_both_paths(self):
        linux = self.manifest["target"]['cfg(target_os = "linux")']["dependencies"]
        self.assertFalse(linux["zbus"].get("optional", False))
        self.assertLessEqual({"default-rt", "proxy", "service"}, set(linux["zbus"]["features"]))
        # RUSTSEC-2026-0752 requires patched releases of both zbus series.
        floors = {"zbus": {5: (5, 19, 3), 6: (6, 12, 0)},
                  "zvariant": {5: (5, 15, 2)}, "zbus_xml": {5: (5, 2, 1)}}
        for name, minimums in floors.items():
            self.assertNotIn(name, self.manifest["patch"]["crates-io"])
            locked = [p for p in self.packages if p["name"] == name]
            self.assertCountEqual([int(p["version"].split(".")[0]) for p in locked], minimums, name)
            for pkg in locked:
                with self.subTest(crate=name, version=pkg["version"]):
                    self.assertEqual(pkg.get("source"), REGISTRY)
                    version = tuple(map(int, pkg["version"].split(".")))
                    self.assertGreaterEqual(version, minimums[version[0]])
                    if name == "zbus":
                        parent = "recordbox" if version[0] == 6 else "accesskit_unix"
                        self.assertIn(f"zbus {pkg['version']}", self.package(parent)["dependencies"], parent)


if __name__ == "__main__":
    unittest.main()
