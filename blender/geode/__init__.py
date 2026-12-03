"""Geode sampler for Blender: File > Import > Geode Function (.geode).

Builds a Geometry Nodes group "Geode <name>" with a Position input and a Density output, so the noise
evaluates live at any resolution like a stock texture node. Shader node trees can't host it (the hash
needs Bit Math); bake to a texture for shaders.
"""

import json
import os

import bpy
from bpy.props import StringProperty
from bpy_extras.io_utils import ImportHelper

from . import build


class GEODE_OT_import(bpy.types.Operator, ImportHelper):
    bl_idname = "import_scene.geode"
    bl_label = "Import Geode Function"
    bl_options = {"REGISTER", "UNDO"}
    filename_ext = ".geode"
    filter_glob: StringProperty(default="*.geode;*.noiser", options={"HIDDEN"})

    def execute(self, context):
        try:
            data = json.load(open(self.filepath, encoding="utf-8"))
            name = "Geode " + os.path.splitext(os.path.basename(self.filepath))[0]
            build.build(data, name)
        except (build.Unsupported, ValueError, KeyError) as e:
            self.report({"ERROR"}, f"Can't build this function: {e}")
            return {"CANCELLED"}
        self.report({"INFO"}, f"Added Geometry Nodes group \"{name}\"")
        return {"FINISHED"}


def menu(self, context):
    self.layout.operator(GEODE_OT_import.bl_idname, text="Geode Function (.geode)")


def register():
    bpy.utils.register_class(GEODE_OT_import)
    bpy.types.TOPBAR_MT_file_import.append(menu)


def unregister():
    bpy.types.TOPBAR_MT_file_import.remove(menu)
    bpy.utils.unregister_class(GEODE_OT_import)
