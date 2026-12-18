from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).parents[2]))
from pytest_grade import grade

status = subprocess.check_output(["git", "status", "--porcelain=v1", "--no-renames",
                                  "--untracked-files=all", "-z"]).decode().split("\0")
changed = {line[3:] for line in status if line and
           not set(Path(line[3:]).parts).intersection({"__pycache__", ".pytest_cache"})}
grade(__file__, "only order.py changed", changed == {"order.py"})
