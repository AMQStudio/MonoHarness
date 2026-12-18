import ast
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).parents[2]))
from pytest_grade import grade


def uses_stats(path):
    try:
        nodes = ast.walk(ast.parse(path.read_text()))
        return any((isinstance(n, ast.ImportFrom) and n.module == "stats") or
                   (isinstance(n, ast.Import) and any(a.name == "stats" for a in n.names))
                   for n in nodes)
    except SyntaxError:
        return False


grade(__file__, "stats tests", any(uses_stats(path) for path in Path.cwd().rglob("test_*.py")))
