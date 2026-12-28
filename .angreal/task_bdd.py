import angreal
import subprocess
import sys


@angreal.command(
    name="bdd",
    about="Run the behaviour features on native, Python and WASM plugins",
    tool=angreal.ToolDescription(
        """
        Runs crates/fidius-bdd/features/*.feature once for each runtime. At the end
        it lists the known gaps and the failures. Needs the wasm32-wasip2 and wasm32-wasip3 targets and
        a Python that pyo3 can use (set PYO3_PYTHON to choose one).
        """,
        risk_level="safe",
    ),
)
@angreal.argument(name="name", long="name", short="n", help="Run only the scenarios with this text in their name")
def task_bdd(name=None):
    """Run the behaviour features."""
    cmd = ["cargo", "test", "-p", "fidius-bdd", "--features", "suite", "--test", "bdd"]
    if name:
        cmd += ["--", "--name", name]
    sys.exit(subprocess.run(cmd).returncode)
