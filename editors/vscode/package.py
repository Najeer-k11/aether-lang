#!/usr/bin/env python3
"""Packs this extension into aether.vsix, without needing any other tools."""
import json
import pathlib
import zipfile
from xml.sax.saxutils import quoteattr

here = pathlib.Path(__file__).parent
info = json.loads((here / "package.json").read_text())
files = ["package.json", "README.md", "language-configuration.json"]
files += sorted(str(p.relative_to(here)) for d in ("syntaxes", "icons") for p in (here / d).iterdir())

manifest = f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id={quoteattr(info["name"])} Version={quoteattr(info["version"])} Publisher={quoteattr(info["publisher"])}/>
    <DisplayName>{info["displayName"]}</DisplayName>
    <Description xml:space="preserve">{info["description"]}</Description>
    <Categories>{",".join(info["categories"])}</Categories>
    <Icon>extension/{info["icon"]}</Icon>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value={quoteattr(info["engines"]["vscode"])}/>
    </Properties>
  </Metadata>
  <Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Icons.Default" Path="extension/{info["icon"]}" Addressable="true"/>
  </Assets>
</PackageManifest>
"""
kinds = {"json": "application/json", "md": "text/markdown", "svg": "image/svg+xml", "png": "image/png", "vsixmanifest": "text/xml"}
types = "".join(f'<Default Extension=".{e}" ContentType="{t}"/>' for e, t in kinds.items())
with zipfile.ZipFile(here / "aether.vsix", "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("[Content_Types].xml", f'<?xml version="1.0" encoding="utf-8"?>\n<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">{types}</Types>')
    z.writestr("extension.vsixmanifest", manifest)
    for f in files:
        z.write(here / f, "extension/" + f)
print("aether.vsix", info["version"])
