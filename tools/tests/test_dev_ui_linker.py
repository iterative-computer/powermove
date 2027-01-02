"""python3 -m unittest discover -s tools/tests"""
from pathlib import Path
import platform
import subprocess
import tempfile
import unittest

LINKER = Path(__file__).resolve().parents[1] / "dev-ui-bin/cc"

# What the app and a patch of it both hold, as a crate compiled twice.
SHARED = """
#include <stdio.h>
int counter = 1;
static int hidden = 1;
int *pointer = &counter;
struct { int first; %s } grows = { 1 };
int starts;
__attribute__((constructor)) static void start(void) { starts++; }
__attribute__((noinline)) static int *hide(int *of) { return of; }
"""
APP = SHARED % "" + """
#include <dlfcn.h>
int anchor = 1;
int main(int count, char **args) {
  counter = 10, *hide(&hidden) = 20, grows.first = 30;
  printf("%p\\n", &anchor), fflush(stdout), getchar();
  void *patch = dlopen(args[1], RTLD_NOW);
  if (!patch) return puts(dlerror()), 1;
  ((void (*)(void))dlsym(patch, "patched"))();
  printf("app %d %d %d starts %d\\n", counter, *hide(&hidden), grows.first, starts);
}
"""
PATCH = SHARED % "int more[8];" + """
int added = 5;
void patched(void) {
  ++*hide(&counter), ++*hide(&hidden), ++*hide(pointer), ++*hide(&grows.first);
  printf("patch %d %d %d added %d\\n", *hide(&counter), *hide(&hidden), *hide(&grows.first), added);
}
"""


@unittest.skipUnless(platform.system() == "Darwin" and platform.machine() == "arm64", "links for Apple silicon")
class Linker(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)

    def cc(self, *args, tool="/usr/bin/cc"):
        subprocess.run([tool, *args], cwd=self.dir, check=True)

    def compile(self, name, source):
        (self.dir / f"{name}.c").write_text(source)
        self.cc("-O0", "-c", f"{name}.c", "-o", f"{name}.o")

    def patched(self, archive):
        self.compile("app", APP)
        self.cc("app.o", "-o", "demo", tool=LINKER)
        self.compile("patch", PATCH)
        before = (self.dir / "patch.o").read_bytes()
        patch = self.dir / "libdemo-patch-1.dylib"
        app = subprocess.Popen([self.dir / "demo", patch], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(app.communicate)
        # The CLI's own object: what the patch takes from the running app.
        (self.dir / "stub.s").write_text(f".globl _anchor\n_anchor = {app.stdout.readline()}")
        self.cc("-c", "stub.s", "-o", "stub.o")
        self.compile("stub_user", "int nothing;")
        inputs = ["patch.o"]
        if archive:
            subprocess.run(["ar", "rc", "libpatch.rlib", "patch.o"], cwd=self.dir, check=True)
            inputs = ["stub_user.o", "-Wl,-force_load", "libpatch.rlib"]
        self.cc("-arch", "arm64", *inputs, str(self.dir / "stub.o"), "-Wl,-dylib", "-o", str(patch), tool=LINKER)
        self.assertEqual((self.dir / "patch.o").read_bytes(), before)
        return app.communicate("\n")[0].splitlines()

    def check(self, lines):
        # `grows` no longer fits the app's, so the patch keeps its own. Nothing
        # the app did as it launched happens again.
        self.assertEqual(lines, ["patch 12 21 2 added 5", "app 12 21 30 starts 1"])

    def test_a_patch_uses_the_apps_statics(self):
        self.check(self.patched(archive=False))

    def test_a_patch_uses_the_apps_statics_from_an_rlib(self):
        self.check(self.patched(archive=True))


if __name__ == "__main__":
    unittest.main()
