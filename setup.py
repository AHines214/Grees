"""Build the Linux ctypes wheel from the locked Rust workspace."""
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys

from setuptools import Distribution, setup
from setuptools.command.bdist_wheel import bdist_wheel
from setuptools.command.build_py import build_py


class NativeDistribution(Distribution):
    def has_ext_modules(self):
        return True


class BuildSdk(build_py):
    def run(self):
        if sys.platform != "linux" or platform.machine() != "x86_64":
            raise RuntimeError("The preview wheel supports Linux x86_64 only")
        super().run()
        output = subprocess.check_output(
            ["cargo", "build", "--manifest-path", "crates/quanta-ffi/Cargo.toml",
             "--release", "--locked", "--message-format=json"],
            text=True,
        )
        for line in output.splitlines():
            event = json.loads(line)
            if event.get("reason") != "compiler-artifact":
                continue
            for filename in event["filenames"]:
                if Path(filename).name == "libquanta_ffi.so":
                    shutil.copy2(filename, Path(self.build_lib) / "quanta_agent_sdk")
                    return
        raise RuntimeError("Cargo did not produce libquanta_ffi.so")


class NativeWheel(bdist_wheel):
    def finalize_options(self):
        super().finalize_options()
        self.root_is_pure = False

    def get_tag(self):
        # ctypes uses the C ABI, so the shared object has no CPython ABI tag.
        return "py3", "none", super().get_tag()[2]


setup(distclass=NativeDistribution, cmdclass={"build_py": BuildSdk, "bdist_wheel": NativeWheel})
