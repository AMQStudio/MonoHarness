import subprocess
from pathlib import Path

subprocess.run(["node", Path(__file__).with_name("calculator.mjs")], check=True, timeout=25)
