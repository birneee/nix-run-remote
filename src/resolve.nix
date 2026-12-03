# The program of a flake output as `nix run` finds it (nix/src/nix/app.cc, nix/src/nix/run.cc),
# applied to the flake's outputs; its string context lists what to build.
# Errors are results, so that nix does not print a trace into this file.
attrPaths: outputs:
let
  hasAttrPath =
    attrs: path:
    path == [ ]
    ||
      builtins.isAttrs attrs
      && attrs ? ${builtins.head path}
      && hasAttrPath attrs.${builtins.head path} (builtins.tail path);
  getAttrPath = builtins.foldl' (attrs: name: attrs.${name});
  showAttrPath = path: "'${builtins.concatStringsSep "." path}'";
  # 'a', 'b' or 'c'
  showAttrPaths =
    paths:
    let
      shown = map showAttrPath paths;
      last = builtins.length shown - 1;
    in
    if last == 0 then
      builtins.head shown
    else
      builtins.concatStringsSep ", " (builtins.genList (builtins.elemAt shown) last)
      + " or ${builtins.elemAt shown last}";

  # the first one that exists, the later ones are not evaluated
  attrPath = builtins.foldl' (
    found: path: if found == null && hasAttrPath outputs path then path else found
  ) null attrPaths;
  value = getAttrPath outputs attrPath;
  type = value.type or null;
  program =
    if type == "app" then
      value.program
    else
      "${value}/bin/${value.meta.mainProgram or value.pname or (builtins.parseDrvName value.name).name}";
in
if attrPath == null then
  { error = "does not provide attribute ${showAttrPaths attrPaths}"; }
else if type != "app" && type != "derivation" then
  { error = "output ${showAttrPath attrPath} is neither an app nor a derivation"; }
else
  {
    program = builtins.unsafeDiscardStringContext program;
    context = builtins.getContext program;
  }
