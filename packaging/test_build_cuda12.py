import re
import unittest

import build_cuda12
import native_checks


class CudaFeatureTests(unittest.TestCase):
    def test_cuda_previews_keep_the_standard_controller_transports(self):
        features = set(build_cuda12.FEATURES.split(","))
        self.assertIn("cuda12", features)
        self.assertLessEqual(native_checks.FEATURES["standard"], features)
        self.assertLessEqual({"rmx-hid", "x1-usb"}, features)

    def test_cuda_features_exist_in_the_manifest(self):
        manifest = build_cuda12.MANIFEST.read_text(encoding="utf-8")
        section = manifest.split("[features]", 1)[1].split("\n[", 1)[0]
        declared = set(re.findall(r"^([a-z0-9-]+)\s*=", section, re.MULTILINE))
        self.assertLessEqual(set(build_cuda12.FEATURES.split(",")), declared)


if __name__ == "__main__":
    unittest.main()
