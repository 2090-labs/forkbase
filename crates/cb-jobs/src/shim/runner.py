# Chronobase runs one attempt of a job with this: it loads the function's entry file, calls its `main` (or `handler`)
# with the job's payload and context, and writes how it ended to CHRONOBASE_RESULT_FILE.
import asyncio, importlib.util, inspect, json, os, sys, traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.append(os.path.dirname(os.environ["CHRONOBASE_ENTRY"]))
import chronobase  # noqa: E402

chronobase._limit_memory()


def out(v):
    with open(os.environ["CHRONOBASE_RESULT_FILE"], "w") as f:
        json.dump(v, f)


try:
    spec = importlib.util.spec_from_file_location("__job__", os.environ["CHRONOBASE_ENTRY"])
    mod = importlib.util.module_from_spec(spec)
    sys.modules["__job__"] = mod
    spec.loader.exec_module(mod)
    fn = getattr(mod, "main", None) or getattr(mod, "handler", None)
    ctx = chronobase.context()
    result = None
    if callable(fn):
        nparams = len(inspect.signature(fn).parameters)
        args = [ctx.payload, ctx][:nparams]
        result = fn(*args)
        if inspect.iscoroutine(result):
            result = asyncio.run(result)
    out({"ok": True, "result": result})
except chronobase.Suspend as s:
    out({"sleep_until": s.until})
except SystemExit as e:
    if e.code not in (None, 0):
        out({"ok": False, "error": f"exited with {e.code}"})
        sys.exit(1)
    out({"ok": True, "result": None})
except BaseException as e:  # noqa: BLE001
    traceback.print_exc()
    out({"ok": False, "error": f"{type(e).__name__}: {e}"})
    sys.stdout.flush()
    os._exit(1)
sys.stdout.flush()
sys.stderr.flush()
os._exit(0)
