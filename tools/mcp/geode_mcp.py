"""A stdio MCP server over the geode.exe command line: schema, describe, build, validate, preview, run a mesh graph; and the
subject workflows (workflows/*.md) as a tool and as prompts.

    claude mcp add geode -- python tools/mcp/geode_mcp.py

Needs Python 3 only. GEODE_EXE names the executable (default: target/release/geode.exe next to this repo, or geode.exe in the
release folder). GEODE_WORKFLOWS names the workflows folder (default: workflows/ two folders up from this file).
"""

import base64
import json
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
_exe = "geode.exe" if os.name == "nt" else "geode"
# In the repository the exe is under target/release; in a release zip it sits at the top, next to tools/ and workflows/.
EXE = os.environ.get("GEODE_EXE") or next((c for c in (os.path.join(ROOT, "target", "release", _exe), os.path.join(ROOT, _exe)) if os.path.exists(c)),
                                          os.path.join(ROOT, "target", "release", _exe))
WORKFLOWS = os.environ.get("GEODE_WORKFLOWS") or os.path.join(ROOT, "workflows")


def workflows():
    """{name: (one-line summary, text)} for each workflows/*.md but the README: the summary is the first plain line."""
    out = {}
    if os.path.isdir(WORKFLOWS):
        for f in sorted(os.listdir(WORKFLOWS)):
            if f.endswith(".md") and f.lower() != "readme.md":
                text = open(os.path.join(WORKFLOWS, f), encoding="utf8").read()
                summary = next((l.strip() for l in text.splitlines() if l.strip() and not l.startswith("#")), "")
                out[f[:-3]] = (summary, text)
    return out


def workflow_text(args):
    found = workflows()
    name = (args.get("name") or "").strip().lower()
    if not name:
        if not found:
            return f"No workflows found in {WORKFLOWS}.", False
        lines = [f"- {n}: {s}" for n, (s, _) in found.items()]
        return "Subject workflows (offer a matching one to the user; load it with name=...; it adds to AGENTS.md, never overrides it):\n" + "\n".join(lines), False
    if name not in found:
        return f"No workflow named {name}; there are: {', '.join(found) or 'none'}.", True
    return found[name][1], False

TOOLS = {
    "geode_schema": ("Every Geode node kind with default settings, enum values and file formats (JSON), and under \"sdf\" the spec for .sdf shapes: brushes, modes, every parameter with its default, presets and the conventions (Y-up, size is full extent, degrees, cylinders along Y). Read this before writing a graph or an .sdf.", {}, lambda a: ["--schema"]),
    "geode_describe": ("A .noisegraph/.meshgraph/.landscape/.sdf as a name-based spec (the format geode_build takes; a .landscape also shows its settings).", {"file": "path of the graph"}, lambda a: ["--describe", a["file"]]),
    "geode_build": (
        "Build a file from a spec. For a .sdf output the spec is {\"shapes\": [{brush|preset|children|points, at, size, rotate, axis, from, to, radius, color, mode, blend, round, mirror, ...}], \"resolution\", \"layer\"}: see \"sdf\" in geode_schema; the result reports bounds, buried shapes and floating pieces. For a graph output:  {\"nodes\": {name: node}, \"edges\": [[from, to, input_port, (output_port)]]}. Settings left out keep defaults. Relative file paths in nodes are relative to the output file's folder. The result is validated. For a .landscape output the spec may also have \"settings\": {seed, world_m, height_m, resolution, fit, water_m}; Landscape nodes (Erosion, Stamp, Heightmap, Select, Layer, Terrace, Craters, Map, Slope) are listed by geode_schema.",
        {"spec": "the spec as a JSON object", "output": "path of the .noisegraph, .meshgraph, .landscape or .sdf to write"},
        None,
    ),
    "geode_validate": ("Check a .noisegraph, .meshgraph, .sdf or .landscape file: errors and warnings. For a .sdf also its bounds, shapes buried inside others, and pieces that float apart from the body.", {"file": "path"}, lambda a: ["--validate", a["file"]]),
    "geode_preview": (
        "Render a PNG of a .noisegraph (slice), .sdf (front, side, top and iso panels with an axis gizmo and a scale bar), mesh (.obj/.ply/.glb) or .landscape (map from above and 3D view side by side, painted in the Layer colours, Erosion nodes run) so you can look at it (read the PNG afterwards).",
        {"file": "input path", "output": "PNG path", "size": "optional pixels per view (default 384)", "up": "optional: 'y' when the mesh is Y-up (OBJ from the SDF side)", "view": "optional, .sdf only: all (default), front, side, top, iso, back, or several separated by commas", "highlight": "optional, .sdf only: the name of a shape or group to tint orange",
         "color": "optional, .sdf only: 'true' draws the shapes' colours", "node": "optional, .meshgraph only: the field node to draw", "tint": "optional, .meshgraph only: colour the surface by a node's value (NAME[:PORT], or r,g,b of three value nodes)",
         "focus": "optional, .sdf and .meshgraph: x,y,z (in the .sdf's units) to centre the views on", "zoom": "optional, .sdf and .meshgraph: magnification about the focus, e.g. 4"},
        lambda a: ["--preview", a["file"], a["output"]] + (["--size", str(a["size"])] if a.get("size") else []) + (["--up", a["up"]] if a.get("up") else []) + (["--view", a["view"]] if a.get("view") else []) + (["--highlight", a["highlight"]] if a.get("highlight") else [])
        + (["--color"] if str(a.get("color", "")).lower() == "true" else []) + sum((["--" + k, str(a[k])] for k in ("node", "tint", "focus", "zoom") if a.get(k)), []),
    ),
    "geode_terrain_graph": (
        "Write the Mesh graph that cuts an exported heightmap into Nanite chunks (Load Mesh in cm with the paint layers loaded, Remesh 250k per chunk, planar UVs, normal/occlusion/curvature maps, the layers' weights baked per chunk and packed as terrain_splat). Edit it with geode_describe / geode_build, run it with geode_run_meshgraph.",
        {"heightmap": "the .png written by geode_landscape_export (its .json beside it)", "output": "path of the .meshgraph to write"},
        lambda a: ["--terrain-graph", a["heightmap"], a["output"]],
    ),
    "geode_run_meshgraph": ("Run a .meshgraph headless: writes its meshes and images. Can take minutes for big terrains.", {"file": "path of the .meshgraph"}, lambda a: ["--headless", "--mesh-graph", a["file"]]),
    "geode_workflows": ("Subject workflows (architecture, geology, ...) that add advice to AGENTS.md for one kind of subject. Without a name: the list with a line each; when the task matches one, offer it to the user before using it. With a name: its text.", {"name": "optional: the workflow to read"}, None),
    "geode_landscape_export": ("Export a Landscape project's 4033 x 4033 heightmap PNG (with a .json sidecar), and one 8-bit weightmap PNG per Layer node (<name>_<layer>.png, listed in the sidecar), headless. Erosion nodes run first.", {"project": "a .landscape file", "output": "PNG path"}, lambda a: ["--headless", "--landscape-export", a["project"], a["output"]]),
}


def run(name, args):
    if name == "geode_workflows":
        return workflow_text(args)
    if name == "geode_build":
        spec_path = args["output"] + ".spec.tmp.json"
        with open(spec_path, "w", encoding="utf8") as f:
            json.dump(args["spec"], f)
        try:
            argv = ["--build", spec_path, args["output"]]
            p = subprocess.run([EXE, *argv], capture_output=True, text=True, timeout=600)
        finally:
            os.remove(spec_path)
    else:
        p = subprocess.run([EXE, *TOOLS[name][2](args)], capture_output=True, text=True, timeout=3600)
    text = (p.stdout + p.stderr).strip()
    if len(text) > 6000:  # a long run logs a line per chunk and map: keep the start and the end, which has the result
        omitted = len(text) - 5500
        text = text[:1500] + f"\n... ({omitted} characters left out; the full log is next to the graph file as .log) ...\n" + text[-4000:]
    return (text or "(no output)") + ("" if p.returncode == 0 else f"\n[exit code {p.returncode}]"), p.returncode != 0


def picture(name, args):
    """The PNG a preview wrote, as an MCP image block (so the caller sees it without a second step)."""
    if name != "geode_preview" or not os.path.exists(args["output"]):
        return []
    with open(args["output"], "rb") as f:
        return [{"type": "image", "data": base64.b64encode(f.read()).decode("ascii"), "mimeType": "image/png"}]


def tool_list():
    out = []
    for name, (doc, props, _) in TOOLS.items():
        schema = {"type": "object", "properties": {k: ({"type": "object"} if k == "spec" else {"type": "string" if k != "size" else "integer"}) | {"description": v} for k, v in props.items()}}
        schema["required"] = [k for k, v in props.items() if not v.startswith("optional")]
        out.append({"name": name, "description": doc, "inputSchema": schema})
    return out


def reply(id_, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": id_}
    msg["error" if error else "result"] = error or result
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def main():
    for line in sys.stdin:
        if not line.strip():
            continue
        req = json.loads(line)
        method, id_ = req.get("method"), req.get("id")
        if id_ is None:
            continue  # a notification (initialized, cancelled): nothing to answer
        if method == "initialize":
            reply(id_, {"protocolVersion": req["params"].get("protocolVersion", "2024-11-05"), "capabilities": {"tools": {}, "prompts": {}}, "serverInfo": {"name": "geode", "version": "1.1"}})
        elif method == "prompts/list":
            reply(id_, {"prompts": [{"name": f"workflow-{n}", "description": f"Geode {n} workflow: {s}"} for n, (s, _) in workflows().items()]})
        elif method == "prompts/get":
            name = req["params"]["name"].removeprefix("workflow-")
            text, failed = workflow_text({"name": name})
            if failed:
                reply(id_, error={"code": -32602, "message": text})
            else:
                reply(id_, {"description": f"Geode {name} workflow", "messages": [{"role": "user", "content": {"type": "text", "text": "Use this Geode workflow for the task, on top of AGENTS.md:\n\n" + text}}]})
        elif method == "tools/list":
            reply(id_, {"tools": tool_list()})
        elif method == "tools/call":
            name, args = req["params"]["name"], req["params"].get("arguments", {})
            if name not in TOOLS:
                reply(id_, error={"code": -32602, "message": f"unknown tool {name}"})
                continue
            try:
                text, failed = run(name, args)
            except Exception as e:  # a missing exe, a missing argument, a timeout
                text, failed = f"{type(e).__name__}: {e}", True
            images = [] if failed else picture(name, args)
            reply(id_, {"content": [{"type": "text", "text": text}] + images, "isError": failed})
        elif method == "ping":
            reply(id_, {})
        else:
            reply(id_, error={"code": -32601, "message": f"unknown method {method}"})


if __name__ == "__main__":
    main()
