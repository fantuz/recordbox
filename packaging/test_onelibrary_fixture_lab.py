"""Run the source-only OneLibrary staging fixture tests in normal packaging CI."""
import importlib.util
from pathlib import Path
import sys


LAB = Path(__file__).resolve().parents[1] / "tools" / "onelibrary-lab"


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_tests(loader, _tests, _pattern):
    prior = sys.modules.get("stage_fixture")
    try:
        sys.modules["stage_fixture"] = load_module("stage_fixture", LAB / "stage_fixture.py")
        tests = load_module("onelibrary_lab_tests", LAB / "test_stage_fixture.py")
    finally:
        if prior is None:
            sys.modules.pop("stage_fixture", None)
        else:
            sys.modules["stage_fixture"] = prior
    return loader.loadTestsFromModule(tests)
