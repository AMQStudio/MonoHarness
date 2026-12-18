"""Run the external suite and workspace tests independently, without network."""
import json
from pathlib import Path
import subprocess


def grade(grader, name, valid):
    checks = [{"name": name, "passed": valid, "detail": name}]
    command = ["uv", "run", "--offline", "--no-project", "--with", "pytest",
               "python", "-B", "-m", "pytest", "-p", "no:cacheprovider", "-q"]
    for suite, args in [("hidden", [Path(grader).with_name("test_hidden.py")]), ("workspace", [])]:
        try:
            result = subprocess.run(command + args, capture_output=True, text=True, timeout=10)
            if result.returncode not in (0, 1, 2, 5) or not result.stdout:
                raise RuntimeError(result.stderr)
            passed, detail = result.returncode == 0, result.stdout[-500:]
        except subprocess.TimeoutExpired:
            passed, detail = False, "Timed out"
        checks.append({"name": suite, "passed": passed, "detail": detail})
    print(json.dumps({"passed": all(c["passed"] for c in checks), "checks": checks}))
