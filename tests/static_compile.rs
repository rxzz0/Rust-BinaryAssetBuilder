use binary_asset_builder::{
    compile::{
        CustomData, compile_map, compile_sdk_global, compile_sdk_maps, compile_sdk_static,
        compile_static,
    },
    linked_stream::check_linked_files,
    manifest::{AssetEntry, AssetId, AssetReferences, ByteOrder, ChunkSizes, Manifest},
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn scratch_root() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("bab-static-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn sdk_static_worldbuilder_warnings_follow_art_placeholders() {
    let root = scratch_root();
    let input = root.join("Mods/Test/Data/Mod.xml");
    let art = root.join("Art/EX");
    let built = root.join("builtmods");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    fs::create_dir_all(&art).unwrap();
    fs::create_dir_all(&built).unwrap();
    fs::write(art.join("pLaCeHoLdEr.TGA"), []).unwrap();
    fs::write(art.join("ArchiveOnly.w3x"), []).unwrap();
    fs::write(
        art.join("TexturePlaceholder.XML"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><AssetDeclaration></AssetDeclaration>",
    )
    .unwrap();
    fs::write(
        art.join("WrongType.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Texture id="TextureFromXml" File="AnotherName.dds"/>
            <OnDemandTexture id="WrongType" File="AnotherName.dds"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = root.join("Stock.xml");
    fs::write(
        &stock,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Texture id="ArchiveOnly" File="Stock.dds"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("Stock.dds"),
        include_bytes!("fixtures/on-demand-texture/probe-rgba.dds"),
    )
    .unwrap();
    fs::write(
        built.join("worldbuilder.manifest"),
        compile_static(&stock, &root, &root).unwrap().manifest,
    )
    .unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <PackedTextureImage id="Present" Texture="Placeholder">
                <Dimensions x="4" y="4"/><Coords x="0" y="0"/><TextureDimensions x="4" y="4"/>
            </PackedTextureImage>
            <PackedTextureImage id="Absent" Texture="ArchiveOnly">
                <Dimensions x="4" y="4"/><Coords x="0" y="0"/><TextureDimensions x="4" y="4"/>
            </PackedTextureImage>
            <PackedTextureImage id="XmlPlaceholder" Texture="textureplaceholder">
                <Dimensions x="4" y="4"/><Coords x="0" y="0"/><TextureDimensions x="4" y="4"/>
            </PackedTextureImage>
            <PackedTextureImage id="XmlDeclaration" Texture="TextureFromXml">
                <Dimensions x="4" y="4"/><Coords x="0" y="0"/><TextureDimensions x="4" y="4"/>
            </PackedTextureImage>
            <PackedTextureImage id="XmlWrongType" Texture="WrongType">
                <Dimensions x="4" y="4"/><Coords x="0" y="0"/><TextureDimensions x="4" y="4"/>
            </PackedTextureImage>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let compile = || {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-static-sdk")
            .arg(&input)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env_remove("BAB_NO_WARNINGS")
            .output()
            .unwrap();
        let warnings = String::from_utf8(result.stderr).unwrap();
        assert!(result.status.success(), "{warnings}");
        warnings
    };
    let warnings = compile();
    assert!(!warnings.contains("Texture:Placeholder"), "{warnings}");
    assert!(
        !warnings.contains("Texture:textureplaceholder"),
        "{warnings}"
    );
    assert!(!warnings.contains("Texture:TextureFromXml"), "{warnings}");
    assert!(warnings.contains("Texture:WrongType"), "{warnings}");
    assert!(warnings.contains("Texture:ArchiveOnly"), "{warnings}");
    let stream = built.join("mods/test/data/mod.manifest");
    let prior = fs::read(&stream).unwrap();
    fs::rename(&art, root.join("RemovedArt")).unwrap();
    let warnings = compile();
    assert!(warnings.contains("Texture:Placeholder"), "{warnings}");
    assert!(
        warnings.contains("Texture:textureplaceholder"),
        "{warnings}"
    );
    assert!(warnings.contains("Texture:TextureFromXml"), "{warnings}");
    assert_eq!(fs::read(&stream).unwrap(), prior);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_animation_in_art_does_not_hide_a_missing_model() {
    let root = scratch_root();
    let input = root.join("Mods/Test/Data/Mod.xml");
    let art = root.join("Art/EX");
    let built = root.join("builtmods");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    fs::create_dir_all(&art).unwrap();
    let w3x = art.join("ModelAndAnimation.w3x");
    fs::write(&w3x, "<AssetDeclaration/>").unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <GameObject id="Probe"><Draws><ScriptedModelDraw id="ModuleTag_Draw">
                <ModelConditionState ParseCondStateType="PARSE_DEFAULT"><Model Name="ModelAndAnimation"/></ModelConditionState>
                <AnimationState ParseCondStateType="PARSE_DEFAULT">
                    <Animation AnimationName="ModelAndAnimation" AnimationMode="LOOP"/>
                </AnimationState>
            </ScriptedModelDraw></Draws><Body><ImmortalBody id="ModuleTag_Body" MaxHealth="1"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let compile = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-static-sdk")
            .arg(&input)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env_remove("BAB_NO_WARNINGS")
            .output()
            .unwrap();
        let warnings = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{warnings}");
        let stream = ["bin", "imp", "manifest", "relo"]
            .map(|ext| fs::read(built.join(format!("mods/test/data/mod.{ext}"))).unwrap());
        (warnings, stream)
    };
    let (warnings, baseline) = compile();
    assert!(!warnings.contains("ModelAndAnimation"), "{warnings}");
    fs::write(
        w3x,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DAnimation id="ModelAndAnimation" NumFrames="1" FrameRate="30"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let (warnings, stream) = compile();
    assert!(
        warnings.contains("BaseRenderAssetType:ModelAndAnimation"),
        "{warnings}"
    );
    assert!(
        !warnings.contains("W3DAnimation:ModelAndAnimation"),
        "{warnings}"
    );
    assert_eq!(stream, baseline);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_finds_qualified_meshes_inside_art_models() {
    let root = scratch_root();
    let input = root.join("Mods/Test/Data/Mod.xml");
    let art = root.join("Art/EX");
    let built = root.join("builtmods");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    fs::create_dir_all(&art).unwrap();
    fs::write(
        art.join("Model.Part.w3x"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DMesh id="MODEL.PART.GEOMETRY"/>
            <W3DCollisionBox id="MODEL.PART.BOUNDS"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(art.join("Model.Part.Missing.w3x"), "<AssetDeclaration/>").unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DContainer id="Probe">
                <SubObject BoneIndex="1"><RenderObject><Mesh>Model.Part.Geometry</Mesh></RenderObject></SubObject>
                <SubObject BoneIndex="1"><RenderObject><Mesh>Model.Part.Missing</Mesh></RenderObject></SubObject>
                <SubObject BoneIndex="1"><RenderObject><CollisionBox>Model.Part.Bounds</CollisionBox></RenderObject></SubObject>
            </W3DContainer>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
        .arg("compile-static-sdk")
        .arg(&input)
        .arg("--sdk-root")
        .arg(&root)
        .arg("--output")
        .arg(&built)
        .env_remove("BAB_NO_WARNINGS")
        .output()
        .unwrap();
    let warnings = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{warnings}");
    assert!(!warnings.contains("Model.Part.Geometry"), "{warnings}");
    assert!(!warnings.contains("Model.Part.Bounds"), "{warnings}");
    assert!(
        warnings.contains("W3DMesh:Model.Part.Missing"),
        "{warnings}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn apt_ui_preserves_dds_with_optional_resize_setting() {
    use binary_asset_builder::compile::compile_apt_ui;

    let root = scratch_root();
    let xml = root.join("briefing.xml");
    let dds = include_bytes!("fixtures/on-demand-texture/probe-rgba.dds");
    fs::write(root.join("briefing.dds"), dds).unwrap();

    for resize in [
        "",
        r#" AllowAutomaticResize="true""#,
        r#" AllowAutomaticResize="false""#,
        r#" AllowAutomaticResize="invalid""#,
    ] {
        fs::write(
            &xml,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                    <Texture id="Briefing" File="briefing.dds" OutputFormat="A8R8G8B8" GenerateMipMaps="false"{resize}/>
                </AssetDeclaration>"#
            ),
        )
        .unwrap();

        let result = compile_apt_ui(&xml, &root);
        if resize.contains("invalid") {
            assert!(
                result
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("unsupported AptUI texture settings")
            );
        } else {
            assert!(result.unwrap().files.bin.ends_with(dds));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let result = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link.components().collect::<PathBuf>())
        .arg(target.components().collect::<PathBuf>())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(windows)]
#[test]
fn apt_ui_accepts_redirected_directory_without_allowing_external_files() {
    use binary_asset_builder::compile::{compile_apt_ui, compile_apt_ui_directory};

    let root = scratch_root();
    let sdk = root.join("RA3 MOD SDK");
    let apt = sdk.join("Mods/Reborn/Data/AptUI");
    let stream = apt.join("Briefing.xml");
    let output = root.join("built");
    let nested = apt.join("assets");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        &stream,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
          <Includes><Include type="all" source="DATA:Reborn/Data/AptUI/assets/briefing.xml"/></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let asset_xml = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
      <AptAptData id="Briefing" File="briefing.apt"/>
    </AssetDeclaration>"#;
    fs::write(nested.join("briefing.xml"), asset_xml).unwrap();
    fs::write(nested.join("briefing.apt"), b"apt test data").unwrap();
    compile_apt_ui_directory(&apt, &sdk, &output).unwrap();
    let manifest_bytes = fs::read(output.join("briefing.manifest")).unwrap();
    let manifest = Manifest::parse(&manifest_bytes).unwrap();
    assert_eq!(
        manifest.assets[0].source_file_name,
        b"DATA:mods/reborn/data/aptui/assets/briefing.xml"
    );
    let names = [
        "briefing.manifest",
        "briefing.bin",
        "briefing.imp",
        "briefing.relo",
    ];
    let expected = names.map(|name| fs::read(output.join(name)).unwrap());

    let redirected = root.join("OneDrive/CNC Files/AptUI");
    fs::create_dir_all(redirected.parent().unwrap()).unwrap();
    fs::rename(&apt, &redirected).unwrap();
    junction(&apt, &redirected);

    compile_apt_ui_directory(&apt, &sdk, &output).unwrap();
    assert_eq!(
        names.map(|name| fs::read(output.join(name)).unwrap()),
        expected
    );
    assert!(
        compile_apt_ui(&redirected.join("Briefing.xml"), &sdk)
            .err()
            .unwrap()
            .to_string()
            .contains("XML lies outside the data root")
    );

    let external = root.join("external");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("briefing.apt"), b"outside the SDK").unwrap();
    junction(&nested.join("outside"), &external);
    fs::write(
        nested.join("briefing.xml"),
        asset_xml.replace("briefing.apt", "outside/briefing.apt"),
    )
    .unwrap();
    assert!(
        compile_apt_ui(&stream, &sdk)
            .err()
            .unwrap()
            .to_string()
            .contains("path lies outside the data root")
    );
    fs::remove_dir(nested.join("outside")).unwrap();
    fs::remove_dir(&apt).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inherited_logic_command_sets_reach_reference_validation() {
    let root = scratch_root();
    fs::create_dir_all(root.join("Schemas/xsd")).unwrap();
    fs::write(
        root.join("Schemas/xsd/CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="BaseInheritableAsset"/>
          <xs:complexType name="LogicCommandSet"><xs:complexContent><xs:extension base="BaseInheritableAsset">
            <xs:sequence><xs:element name="Cmd" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
          </xs:extension></xs:complexContent></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    let xml = root.join("commands.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
      <LogicCommandSet id="Base"><Cmd>First</Cmd></LogicCommandSet>
      <LogicCommandSet id="Child" inheritFrom="Base"><Cmd>Second</Cmd></LogicCommandSet>
    </AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_static(&xml, &root, &root)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("unresolved reference") && error.contains("LogicCommandSet"),
        "{error}"
    );
}

#[test]
fn ai_inheritance_applies_remove_and_replace_to_named_states() {
    let root = scratch_root();
    let input = root.join("ai.xml");
    fs::write(root.join("base.xml"), r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><AIPersonalityDefinition id="Base" PersonalityType="Base"><StrategicState id="RemoveMe" State="NoSuchState"/><StrategicState id="ReplaceMe" State="OtherMissingState" Difficulty="EASY"/><CountAsStructureForBuildPurposesFilter/></AIPersonalityDefinition></AssetDeclaration>"#).unwrap();
    fs::write(&input, r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xai="uri:ea.com:eala:asset:instance"><Includes><Include type="instance" source="base.xml"/></Includes><AIPersonalityDefinition id="Derived" PersonalityType="Derived" inheritFrom="Base"><StrategicState id="RemoveMe" xai:joinAction="Remove"/><StrategicState id="ReplaceMe" xai:joinAction="Replace" State="Valid"/></AIPersonalityDefinition><AIStrategicStateDefinition id="Valid"><Heuristic><ConstantHeuristic Weight="1"/></Heuristic></AIStrategicStateDefinition></AssetDeclaration>"#).unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.name == b"AIPersonalityDefinition:Derived")
        .unwrap();
    assert_eq!(asset.references.iter().len(), 1);
    let offset = 4 + manifest
        .assets
        .iter()
        .take_while(|other| other.id != asset.id)
        .map(|other| other.chunk_sizes.instance as usize)
        .sum::<usize>();
    let word = |i: usize| {
        u32::from_le_bytes(
            stream.files.bin[offset + i..offset + i + 4]
                .try_into()
                .unwrap(),
        )
    };
    assert_eq!(word(340), 1);
    assert_eq!(word(word(344) as usize + 8), 15);
    fs::remove_file(input).unwrap();
    fs::remove_file(root.join("base.xml")).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn ui_config_asset_id_matches_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui-config");
    let stream = compile_static(&root.join("ui-asset-id.xml"), &root, &root).unwrap();
    assert_eq!(
        &stream.files.bin[4..],
        &include_bytes!("fixtures/ui-config/ui-asset-id.bin")[4..]
    );
    assert_eq!(
        &stream.files.relo[4..],
        &include_bytes!("fixtures/ui-config/ui-asset-id.relo")[4..]
    );
    assert_eq!(
        &stream.files.imp[4..],
        &include_bytes!("fixtures/ui-config/ui-asset-id.imp")[4..]
    );
}

#[test]
fn embedded_dds_texture_matches_ea_payload_and_relocations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/on-demand-texture");
    let stream = compile_static(&root.join("texture-probe.xml"), &root, &root).unwrap();
    let oracle = include_bytes!("fixtures/on-demand-texture/texture-probe.asset");
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(manifest.assets[0].type_hash, 0x9f5f_f8da);
    assert_eq!(
        manifest.assets[0].instance_hash.to_le_bytes(),
        oracle[12..16]
    );
    let split = oracle.len() - 8;
    assert_eq!(&stream.files.bin[4..], &oracle[32..split]);
    assert_eq!(&stream.files.relo[4..], &oracle[split..]);
}

#[test]
fn on_demand_texture_sidecar_matches_ea_dds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/on-demand-texture");
    let stream = compile_static(&root.join("on-demand-convert.xml"), &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 2);
    assert_eq!(&stream.files.bin[4..], &[0; 16]);
    for asset in &manifest.assets {
        let oracle: &[u8] = if asset.name == b"OnDemandTexture:ProbeToDxt" {
            include_bytes!("fixtures/on-demand-texture/dxt.cdata")
        } else {
            assert_eq!(asset.name, b"OnDemandTexture:ProbeToRgba");
            include_bytes!("fixtures/on-demand-texture/rgba.cdata")
        };
        let prefix = format!(
            "{:08x}.{:08x}.{:08x}.",
            asset.id.type_id, asset.type_hash, asset.id.instance_id
        );
        let (_, custom) = stream
            .custom_data
            .iter()
            .find(|(name, _)| name.starts_with(&prefix))
            .unwrap();
        let CustomData::Bytes(data) = custom else {
            panic!("expected DDS sidecar")
        };
        assert_eq!(data.as_slice(), oracle);
        assert_eq!(&data[12..16], &asset.instance_hash.to_le_bytes());
    }
}

#[test]
fn static_prebuilt_dds_preserves_partial_mipmaps_and_dimensions() {
    let root = scratch_root();
    let input = root.join("probe.xml");
    let texture = root.join("partial.dds");
    // A 12x8 DXT3 DDS with only the 12x8 and 6x4 levels.
    let mut header = [0u32; 32];
    header[0] = u32::from_le_bytes(*b"DDS ");
    header[1] = 124;
    header[2] = 0x000a_1007;
    header[3..8].copy_from_slice(&[8, 12, 96, 0, 2]);
    header[19] = 32;
    header[20] = 4;
    header[21] = u32::from_le_bytes(*b"DXT3");
    header[27] = 0x0040_1008;
    let mut dds: Vec<_> = header.into_iter().flat_map(u32::to_le_bytes).collect();
    dds.extend(0..128);
    fs::write(&texture, &dds).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Texture id="Embedded" File="partial.dds"/>
            <OnDemandTexture id="Cube" File="partial.dds" Type="CubeTexture"/>
            <OnDemandTexture id="Demand" File="partial.dds" GenerateMipMaps="true" AllowAutomaticResize="true" OutputFormat="DXT5"/>
        </AssetDeclaration>"#,
    )
    .unwrap();

    let stream = compile_static(&input, &root, &root).unwrap();
    assert!(stream.files.bin.ends_with(&dds));
    assert_eq!(stream.custom_data.len(), 2);
    for (_, custom) in &stream.custom_data {
        let CustomData::Bytes(sidecar) = custom else {
            panic!("expected a DDS sidecar")
        };
        assert_eq!(&sidecar[40..sidecar.len() - 8], &dds);
    }
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let mut offset = 4;
    for asset in manifest.assets {
        if asset.name == b"OnDemandTexture:Cube" {
            assert_eq!(
                &stream.files.bin[offset..offset + 8],
                &[0, 0, 0, 0, 2, 0, 0, 0]
            );
        }
        offset += asset.chunk_sizes.instance as usize;
    }

    fs::write(texture, &dds[..dds.len() - 1]).unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(error.to_string().contains("truncated DDS pixel data"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn audio_file_pcm_payload_and_cdata_match_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio-pcm");
    let stream = compile_static(&root.join("audio-file-pcm.xml"), &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 3);
    let mut offset = 4;
    let mut relocation = 4;
    for entry in &manifest.assets {
        let (asset, cdata): (&[u8], &[u8]) = if entry.name == b"AudioFile:PcmRamProbe" {
            (
                include_bytes!("fixtures/audio-pcm/ram.asset"),
                include_bytes!("fixtures/audio-pcm/ram.cdata"),
            )
        } else {
            assert!(matches!(
                entry.name,
                b"AudioFile:PcmDefaultProbe" | b"AudioFile:PcmStreamProbe"
            ));
            (
                include_bytes!("fixtures/audio-pcm/streamed.asset"),
                include_bytes!("fixtures/audio-pcm/streamed.cdata"),
            )
        };
        let payload_len = entry.chunk_sizes.instance as usize;
        let relo_len = entry.chunk_sizes.relocations as usize;
        assert_eq!(
            &stream.files.bin[offset..offset + payload_len],
            &asset[32..32 + payload_len]
        );
        assert_eq!(
            &stream.files.relo[relocation..relocation + relo_len],
            &asset[32 + payload_len..]
        );
        let prefix = format!(
            "{:08x}.{:08x}.{:08x}.",
            entry.id.type_id, entry.type_hash, entry.id.instance_id
        );
        let (_, custom) = stream
            .custom_data
            .iter()
            .find(|(name, _)| name.starts_with(&prefix))
            .unwrap();
        let CustomData::Bytes(bytes) = custom else {
            panic!("expected generated PCM")
        };
        assert_eq!(bytes, cdata);
        offset += payload_len;
        relocation += relo_len;
    }
}

#[test]
fn audio_file_xas_stream_and_cdata_match_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio-xas");
    let stream = compile_static(&root.join("probe.xml"), &root, &root).unwrap();
    assert_eq!(
        stream.manifest,
        include_bytes!("fixtures/audio-xas/probe.manifest")
    );
    assert_eq!(
        stream.files.bin,
        include_bytes!("fixtures/audio-xas/probe.bin")
    );
    assert_eq!(
        stream.files.relo,
        include_bytes!("fixtures/audio-xas/probe.relo")
    );
    assert_eq!(
        stream.files.imp,
        include_bytes!("fixtures/audio-xas/probe.imp")
    );
    assert_eq!(stream.custom_data.len(), 2);
    for (filename, expected) in [
        (
            "166b084d.53c81e47.99923596.dc12a8d7.cdata",
            include_bytes!("fixtures/audio-xas/ram.cdata").as_slice(),
        ),
        (
            "166b084d.53c81e47.bcadb923.200c98f1.cdata",
            include_bytes!("fixtures/audio-xas/streamed.cdata").as_slice(),
        ),
    ] {
        let (_, custom) = stream
            .custom_data
            .iter()
            .find(|(name, _)| name == filename)
            .unwrap();
        let CustomData::Bytes(bytes) = custom else {
            panic!("expected generated XAS")
        };
        assert_eq!(bytes, expected);
    }
}

#[test]
fn audio_file_24_bit_pcm_and_xas_match_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio-24-bit");
    let stream = compile_static(&root.join("packed.xml"), &root, &root).unwrap();

    for (filename, expected) in [
        (
            "166b084d.53c81e47.4b2534e6.a10c1ba2.cdata",
            include_bytes!("fixtures/audio-24-bit/pcm-ram.cdata").as_slice(),
        ),
        (
            "166b084d.53c81e47.5221a24c.9d41c359.cdata",
            include_bytes!("fixtures/audio-24-bit/xas-stream.cdata").as_slice(),
        ),
    ] {
        let (_, custom) = stream
            .custom_data
            .iter()
            .find(|(name, _)| name == filename)
            .unwrap();
        let CustomData::Bytes(bytes) = custom else {
            panic!("expected generated audio")
        };
        assert_eq!(bytes, expected, "{filename}");
    }
}

#[test]
fn game_object_minimal_matches_ea_oracle() {
    for (name, xml, expected_manifest, bin, relo, imp) in [
        (
            "building.xml",
            include_bytes!("fixtures/game-object-building.xml").as_slice(),
            include_bytes!("fixtures/game-object-building.manifest").as_slice(),
            include_bytes!("fixtures/game-object-building.bin").as_slice(),
            include_bytes!("fixtures/game-object-building.relo").as_slice(),
            include_bytes!("fixtures/game-object-building.imp").as_slice(),
        ),
        (
            "unpack.xml",
            include_bytes!("fixtures/game-object-unpack.xml").as_slice(),
            include_bytes!("fixtures/game-object-unpack.manifest").as_slice(),
            include_bytes!("fixtures/game-object-unpack.bin").as_slice(),
            include_bytes!("fixtures/game-object-unpack.relo").as_slice(),
            include_bytes!("fixtures/game-object-unpack.imp").as_slice(),
        ),
        (
            "sell.xml",
            include_bytes!("fixtures/game-object-sell.xml").as_slice(),
            include_bytes!("fixtures/game-object-sell.manifest").as_slice(),
            include_bytes!("fixtures/game-object-sell.bin").as_slice(),
            include_bytes!("fixtures/game-object-sell.relo").as_slice(),
            include_bytes!("fixtures/game-object-sell.imp").as_slice(),
        ),
        (
            "physics.xml",
            include_bytes!("fixtures/game-object-physics.xml").as_slice(),
            include_bytes!("fixtures/game-object-physics.manifest").as_slice(),
            include_bytes!("fixtures/game-object-physics.bin").as_slice(),
            include_bytes!("fixtures/game-object-physics.relo").as_slice(),
            include_bytes!("fixtures/game-object-physics.imp").as_slice(),
        ),
        (
            "bare.xml",
            include_bytes!("fixtures/game-object-bare.xml").as_slice(),
            include_bytes!("fixtures/game-object-bare.manifest").as_slice(),
            include_bytes!("fixtures/game-object-bare.bin").as_slice(),
            include_bytes!("fixtures/game-object-bare.relo").as_slice(),
            include_bytes!("fixtures/game-object-bare.imp").as_slice(),
        ),
        (
            "probe.xml",
            include_bytes!("fixtures/game-object-minimal.xml").as_slice(),
            include_bytes!("fixtures/game-object-minimal.manifest").as_slice(),
            include_bytes!("fixtures/game-object-minimal.bin").as_slice(),
            include_bytes!("fixtures/game-object-minimal.relo").as_slice(),
            include_bytes!("fixtures/game-object-minimal.imp").as_slice(),
        ),
        (
            "variant.xml",
            include_bytes!("fixtures/game-object-variant.xml").as_slice(),
            include_bytes!("fixtures/game-object-variant.manifest").as_slice(),
            include_bytes!("fixtures/game-object-variant.bin").as_slice(),
            include_bytes!("fixtures/game-object-variant.relo").as_slice(),
            include_bytes!("fixtures/game-object-variant.imp").as_slice(),
        ),
        (
            "default.xml",
            include_bytes!("fixtures/game-object-default-health.xml").as_slice(),
            include_bytes!("fixtures/game-object-default-health.manifest").as_slice(),
            include_bytes!("fixtures/game-object-default-health.bin").as_slice(),
            include_bytes!("fixtures/game-object-default-health.relo").as_slice(),
            include_bytes!("fixtures/game-object-default-health.imp").as_slice(),
        ),
        (
            "active.xml",
            include_bytes!("fixtures/game-object-active-body.xml").as_slice(),
            include_bytes!("fixtures/game-object-active-body.manifest").as_slice(),
            include_bytes!("fixtures/game-object-active-body.bin").as_slice(),
            include_bytes!("fixtures/game-object-active-body.relo").as_slice(),
            include_bytes!("fixtures/game-object-active-body.imp").as_slice(),
        ),
        (
            "fields.xml",
            include_bytes!("fixtures/game-object-fields-all.xml").as_slice(),
            include_bytes!("fixtures/game-object-fields-all.manifest").as_slice(),
            include_bytes!("fixtures/game-object-fields-all.bin").as_slice(),
            include_bytes!("fixtures/game-object-fields-all.relo").as_slice(),
            include_bytes!("fixtures/game-object-fields-all.imp").as_slice(),
        ),
        (
            "scalar-fields.xml",
            include_bytes!("fixtures/game-object-scalar-fields.xml").as_slice(),
            include_bytes!("fixtures/game-object-scalar-fields.manifest").as_slice(),
            include_bytes!("fixtures/game-object-scalar-fields.bin").as_slice(),
            include_bytes!("fixtures/game-object-scalar-fields.relo").as_slice(),
            include_bytes!("fixtures/game-object-scalar-fields.imp").as_slice(),
        ),
        (
            "smc.xml",
            include_bytes!("fixtures/game-object-behavior-basic-smc.xml").as_slice(),
            include_bytes!("fixtures/game-object-behavior-basic-smc.manifest").as_slice(),
            include_bytes!("fixtures/game-object-behavior-basic-smc.bin").as_slice(),
            include_bytes!("fixtures/game-object-behavior-basic-smc.relo").as_slice(),
            include_bytes!("fixtures/game-object-behavior-basic-smc.imp").as_slice(),
        ),
    ] {
        let root = scratch_root();
        let input = root.join(name);
        fs::write(&input, xml).unwrap();
        let stream = compile_static(&input, &root, &root).unwrap();
        let manifest = Manifest::parse(&stream.manifest).unwrap();
        let oracle = Manifest::parse(expected_manifest).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert_eq!(stream.files.bin.len(), bin.len(), "{name} binary length");
        assert_eq!(
            stream
                .files
                .bin
                .iter()
                .zip(bin)
                .position(|(actual, expected)| actual != expected),
            None,
            "{name} first binary mismatch"
        );
        assert_eq!(stream.files.relo, relo);
        assert_eq!(stream.files.imp, imp);
        assert_eq!(manifest.assets[0].type_hash, oracle.assets[0].type_hash);
        assert_eq!(
            manifest.assets[0].instance_hash,
            oracle.assets[0].instance_hash
        );
        assert_eq!(manifest.assets[0].tokenized, oracle.assets[0].tokenized);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn game_object_rejects_case_insensitive_duplicate_inherited_module_ids() {
    let root = scratch_root();
    copy_bundled_sdk_schema(Path::new(env!("CARGO_MANIFEST_DIR")), &root);
    let input = root.join("modules.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <GameObject id="Parent">
                <Behaviors><ClearanceTestingSlowDeathBehavior id="First"/></Behaviors>
                <Body><ImmortalBody id="Body" MaxHealth="1"/></Body>
            </GameObject>
            <GameObject id="Child" inheritFrom="Parent">
                <Behaviors><HelicopterSlowDeath id="first"/></Behaviors>
            </GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("GameObject Child has 2 modules with the name"),
        "{error}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn game_object_verifies_animation_states_per_draw() {
    let root = scratch_root();
    let input = root.join("draw.xml");
    let default = r#"<AnimationState ParseCondStateType="PARSE_DEFAULT"/>"#;
    let script = r#"<AnimationState ParseCondStateType="PARSE_DEFAULT"><Script>CurDrawableSetTransitionAnimState ("Ready")</Script></AnimationState>"#;
    let moving = r#"<AnimationState ParseCondStateType="PARSE_NORMAL" ConditionsYes="MOVING" StateName="Ready"/>"#;
    let attacking = r#"<AnimationState ParseCondStateType="PARSE_NORMAL" ConditionsYes="ATTACKING" StateName="Ready"/>"#;
    let last_call = script.replace(
        "<Script>",
        "<Script>CurDrawableSetTransitionAnimState(\"Invalid\")\n",
    );
    for (states, expected) in [
        (format!("{default}{default}"), Some("2 default animation states")),
        (
            r#"<AnimationState ParseCondStateType="PARSE_NORMAL" ConditionsYes="MOVING ATTACKING"/><AnimationState ParseCondStateType="PARSE_NORMAL" ConditionsYes="ATTACKING MOVING"/>"#.to_owned(),
            Some("duplicate ConditionsYes"),
        ),
        (script.to_owned(), Some("an invalid scripted StateName")),
        (format!("{script}{moving}{attacking}"), Some("an ambiguous scripted StateName")),
        (format!("{script}{moving}"), None),
        (format!("{last_call}{moving}"), None),
        (format!("{moving}{attacking}"), None),
    ] {
        fs::write(
            &input,
            format!(r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                <GameObject id="DrawObject">
                    <Draws>
                        <ScriptedModelDraw id="Draw">{states}</ScriptedModelDraw>
                        <ScriptedModelDraw id="OtherDraw">{default}{moving}</ScriptedModelDraw>
                    </Draws>
                    <Body><ImmortalBody id="Body" MaxHealth="1"/></Body>
                </GameObject>
            </AssetDeclaration>"#),
        )
        .unwrap();
        let result = compile_static(&input, &root, &root);
        if let Some(expected) = expected {
            let error = result.err().expect("invalid animation state accepted");
            assert!(error.to_string().contains(expected), "{error}");
        } else {
            assert!(result.is_ok(), "{:?}", result.err());
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn game_object_rejects_nonfinite_health() {
    let root = scratch_root();
    let input = root.join("bad-health.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><GameObject id="BadHealth"><Body><ImmortalBody id="ModuleTag_Body" MaxHealth="NaN" /></Body></GameObject></AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(error.to_string().contains("invalid MaxHealth"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_reference_order_and_explicit_empty_fields_match_ea() {
    let root = scratch_root();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_bundled_sdk_schema(repo, &root);
    let fixtures = repo.join("tests/fixtures/static-ea-parity");
    let data = root.join("Mods/GenEvoParity555/Data");
    let output = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();

    for name in ["referenceorder", "particlebone"] {
        let xml = format!("{name}.xml");
        let input = data.join(&xml);
        fs::copy(fixtures.join(xml), &input).unwrap();
        compile_sdk_static(&input, &root, &output).unwrap();

        for suffix in ["bin", "imp", "relo", "manifest"] {
            let file = format!("{name}.{suffix}");
            let actual = fs::read(output.join("mods/genevoparity555/data").join(&file)).unwrap();
            let expected = fs::read(fixtures.join(&file)).unwrap();
            assert_eq!(actual, expected, "{file}");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_builds_without_an_ea_compiler_and_preserves_outputs_on_failure() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="example" Filename="example" />
        </AssetDeclaration>"#,
    )
    .unwrap();

    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/example/data");
    let files = [
        "mod.manifest",
        "mod.bin",
        "mod.relo",
        "mod.imp",
        "mod.version",
    ];
    let expected = files.map(|name| fs::read(output.join(name)).unwrap());
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Unsupported id="example" />
        </AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unsupported static asset type Unsupported")
    );
    assert_eq!(
        files.map(|name| fs::read(output.join(name)).unwrap()),
        expected
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_reports_occupied_staging_path_and_preserves_recovery_files() {
    let root = scratch_root();
    let input = root.join("Mods/Example/Data/Mod.xml");
    let built = root.join("builtmods");
    let output = built.join("mods/example/data");
    let stage = output.join(".rust-streams");
    let recovery = stage.join("previous/mod.bin");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" />"#,
    )
    .unwrap();
    fs::create_dir_all(recovery.parent().unwrap()).unwrap();
    fs::write(&recovery, b"previous output").unwrap();

    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    let diagnostic = error.to_string().replace('\\', "/");
    let expected = stage.display().to_string().replace('\\', "/");
    assert!(diagnostic.contains(&expected), "{diagnostic}");
    assert_eq!(fs::read(&recovery).unwrap(), b"previous output");
    assert!(!output.join("mod.manifest").exists());

    let saved = root.join("saved-stage");
    fs::rename(&stage, &saved).unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    assert!(output.join("mod.manifest").is_file());
    assert!(!stage.exists());
    assert_eq!(
        fs::read(saved.join("previous/mod.bin")).unwrap(),
        b"previous output"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_retries_abandoned_staging_without_interrupting_active_publication() {
    let root = scratch_root();
    let input = root.join("Mods/Example/Data/Mod.xml");
    let built = root.join("builtmods");
    let output = built.join("mods/example/data");
    let stage = output.join(".rust-streams");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" />"#,
    )
    .unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let baseline = fs::read(output.join("mod.manifest")).unwrap();

    let partial = stage.join("new/mod.manifest");
    fs::create_dir_all(partial.parent().unwrap()).unwrap();
    fs::write(&partial, b"incomplete").unwrap();
    let owner = fs::File::create(stage.join("owner-test")).unwrap();
    owner.try_lock().unwrap();
    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(fs::read(&partial).unwrap(), b"incomplete");
    drop(owner);

    let publishing = stage.join("publishing");
    fs::write(&publishing, b"").unwrap();
    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&partial).unwrap(), b"incomplete");

    fs::remove_file(publishing).unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    assert!(!stage.exists());
    assert_eq!(fs::read(output.join("mod.manifest")).unwrap(), baseline);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_treats_missing_source_includes_as_empty() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("BuiltMods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("Mod.xml");
    let xml = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes>
            <Include type="all" source="ART:Missing.w3x"/>
            <Include type="instance" source="MissingInstance.xml"/>
        </Includes>
        <Video id="example" Filename="example"/>
    </AssetDeclaration>"#;
    fs::write(&input, xml).unwrap();

    let result = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
        .args(["compile-static-sdk"])
        .arg(&input)
        .arg("--sdk-root")
        .arg(&root)
        .arg("--output")
        .arg(&built)
        .env("BAB_NO_WARNINGS", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{stderr}");
    assert!(
        stderr.contains("Error: Input file 'ART:Missing.w3x' not found"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Error: Input file 'MissingInstance.xml' not found"),
        "{stderr}"
    );
    let bytes = fs::read(built.join("mods/example/data/mod.manifest")).unwrap();
    assert_eq!(
        Manifest::parse(&bytes).unwrap().assets[0].name,
        b"Video:example"
    );

    fs::write(&input, xml.replace("type=\"all\"", "type=\"reference\"")).unwrap();
    assert_eq!(
        compile_sdk_static(&input, &root, &built)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_reuses_stock_assets_also_present_in_instance_includes() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("BuiltMods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&built).unwrap();
    fs::create_dir(root.join("SageXml")).unwrap();
    let stock_xml = root.join("SageXml/Static.xml");
    fs::write(
        &stock_xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <LogicCommand id="StockCommand" Type="STOP"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = compile_static(&stock_xml, &root, &built).unwrap();
    let stock_manifest = Manifest::parse(&stock.manifest).unwrap();
    fs::write(built.join("static.manifest"), &stock.manifest).unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="instance" source="DATA:Static.xml"/>
                <Include type="reference" source="DATA:Static.xml"/>
            </Includes>
            <LogicCommandSet id="Commands"><Cmd>StockCommand</Cmd></LogicCommandSet>
        </AssetDeclaration>"#,
    )
    .unwrap();

    compile_sdk_static(&input, &root, &built).unwrap();
    let bytes = fs::read(built.join("mods/example/data/mod.manifest")).unwrap();
    let compiled = Manifest::parse(&bytes).unwrap();
    let [commands] = compiled.assets.as_slice() else {
        panic!("expected only the local command set");
    };
    assert_eq!(commands.name, b"LogicCommandSet:Commands");
    assert_eq!(
        commands.references.iter().collect::<Vec<_>>(),
        [stock_manifest.assets[0].id]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_selects_referenced_instances_from_distinct_sources() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("BuiltMods");
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&built).unwrap();
    fs::create_dir_all(&schemas).unwrap();
    fs::create_dir(root.join("SageXml")).unwrap();
    let stock = root.join("SageXml/Static.xml");
    fs::write(
        &stock,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><LogicCommand id="StockCommand" Type="STOP"/></AssetDeclaration>"#,
    )
    .unwrap();
    let manifest = compile_static(&stock, &root, &built).unwrap().manifest;
    fs::write(built.join("static.manifest"), manifest).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xas="uri:ea.com:eala:asset:schema">
            <xs:simpleType name="WeakReference"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:simpleType name="GameObjectWeakRef" xas:refType="GameObject"><xs:restriction base="WeakReference"/></xs:simpleType>
            <xs:complexType name="GameObject"><xs:sequence>
                <xs:element name="EquivalentTo" type="GameObjectWeakRef" minOccurs="0"/>
                <xs:element name="Body"><xs:complexType><xs:choice><xs:element name="PropBody"/></xs:choice></xs:complexType></xs:element>
            </xs:sequence></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    fs::write(
        data.join("Instances.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <LogicCommand id="StockCommand" Type="STOP"/>
            <GameObject id="Target"><Body><PropBody id="Body"/></Body></GameObject>
            <GameObject id="Unused"><Body><PropBody id="Body"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="reference" source="DATA:Static.xml"/>
                <Include type="instance" source="Instances.xml"/>
            </Includes>
            <LogicCommandSet id="Commands"><Cmd>StockCommand</Cmd></LogicCommandSet>
            <GameObject id="Owner"><EquivalentTo>Target</EquivalentTo><Body><PropBody id="Body"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let bytes = fs::read(built.join("mods/example/data/mod.manifest")).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!(manifest.assets.len(), 4);
    assert!(
        manifest
            .assets
            .iter()
            .any(|asset| asset.name == b"GameObject:Target")
    );
    assert!(
        manifest
            .assets
            .iter()
            .any(|asset| asset.name == b"LogicCommand:StockCommand")
    );
    let owner = manifest
        .assets
        .iter()
        .find(|asset| asset.name == b"GameObject:Owner")
        .unwrap();
    assert_eq!(owner.references.iter().len(), 0);
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 16);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_copies_mp3_sidecars_and_links_music_tracks() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("BuiltMods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("Mod.xml");
    let mut mp3 = [0; 417];
    mp3[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
    fs::write(data.join("Example.mp3"), mp3).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <MP3MusicTrack id="Track"><Filename>Song</Filename></MP3MusicTrack>
            <AudioFileMP3Passthrough id="Song" File="Example.mp3" IsStreamed="false"/>
        </AssetDeclaration>"#,
    )
    .unwrap();

    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/example/data");
    let bytes = fs::read(output.join("mod.manifest")).unwrap();
    let compiled = Manifest::parse(&bytes).unwrap();
    let [audio, track] = compiled.assets.as_slice() else {
        panic!("expected the MP3 file and track");
    };
    assert_eq!(audio.type_hash, 0x927b_908a);
    assert_eq!(track.references.iter().collect::<Vec<_>>(), [audio.id]);
    let sidecar = format!(
        "{:08x}.{:08x}.{:08x}.{:08x}.cdata",
        audio.id.type_id, audio.type_hash, audio.id.instance_id, audio.instance_hash
    );
    assert_eq!(
        fs::read(output.join("mod/cdata").join(sidecar)).unwrap(),
        mp3
    );
    assert_eq!(
        &fs::read(output.join("mod.bin")).unwrap()[16..20],
        &[2, 0, 0, 0]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_warns_only_for_strong_references_without_changing_streams() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("BuiltMods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&built).unwrap();
    let stock_xml = root.join("Stock.xml");
    fs::write(
        &stock_xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <GameObject id="StockOnly"><Body><ActiveBody id="Body" MaxHealth="100"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = compile_static(&stock_xml, &root, &built).unwrap();
    fs::write(built.join("static.manifest"), stock.manifest).unwrap();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:xas="uri:ea.com:eala:asset:schema">
            <xs:simpleType name="WeakReference"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:simpleType name="GameObjectWeakRef" xas:refType="GameObject">
                <xs:restriction base="WeakReference"/>
            </xs:simpleType>
            <xs:simpleType name="LogicCommandSetWeakRef" xas:refType="LogicCommandSet">
                <xs:restriction base="WeakReference"/>
            </xs:simpleType>
            <xs:complexType name="GameObject">
                <xs:sequence>
                    <xs:element name="EquivalentTo" type="GameObjectWeakRef" minOccurs="0" maxOccurs="unbounded"/>
                    <xs:element name="Body" type="BodyModule"/>
                </xs:sequence>
                <xs:attribute name="CommandSet" type="LogicCommandSetWeakRef"/>
            </xs:complexType>
            <xs:complexType name="BodyModule"><xs:choice>
                <xs:element name="ActiveBody" type="ActiveBodyModuleData"/>
            </xs:choice></xs:complexType>
            <xs:complexType name="ActiveBodyModuleData">
                <xs:attribute name="MaxHealth" type="SageReal" use="required"/>
            </xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <GameObject id="LocalOnly"><Body><ActiveBody id="Body" MaxHealth="100"/></Body></GameObject>
            <LogicCommandSet id="TestCommands"><Cmd>LogicCommand:MissingAction</Cmd></LogicCommandSet>
            <GameObject id="Owner" CommandSet="MissingCommands">
                <EquivalentTo>LocalOnly</EquivalentTo>
                <EquivalentTo>stockonly</EquivalentTo>
                <EquivalentTo>MissingUnit</EquivalentTo>
                <EquivalentTo>MissingUnit</EquivalentTo>
                <Body><ActiveBody id="Body" MaxHealth="100"/></Body>
            </GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let compile = |silence| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-static-sdk")
            .arg(&input)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env("BAB_NO_WARNINGS", if silence { "1" } else { "0" })
            .output()
            .unwrap();
        let warnings = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{warnings}");
        warnings
    };
    let warnings = compile(false);
    let missing = warnings
        .lines()
        .filter(|line| line.starts_with("Warning: Unknown asset "))
        .collect::<Vec<_>>();
    assert_eq!(missing.len(), 1, "{warnings}");
    assert!(
        missing[0].contains(
            "'LogicCommand:MissingAction' referenced from 'LogicCommandSet:TestCommands'"
        )
    );
    assert!(missing[0].contains("in 'file://"));
    let output = built.join("mods/example/data");
    let read_stream = || {
        ["manifest", "bin", "relo", "imp"]
            .map(|ext| fs::read(output.join(format!("mod.{ext}"))).unwrap())
    };
    let stream = read_stream();
    assert!(compile(true).is_empty());
    assert_eq!(read_stream(), stream);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_schema_reports_required_errors_and_keeps_building_after_optional_warnings() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("builtmods");
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="AssetDeclaration"><xs:complexType><xs:choice>
                <xs:element name="GameObject" type="GameObject"/>
            </xs:choice></xs:complexType></xs:element>
            <xs:complexType name="GameObject"><xs:sequence>
                <xs:element name="Body" type="BodyModule" minOccurs="1"/>
                <xs:element name="Behaviors" type="BehaviorModules" minOccurs="0"/>
                <xs:element name="AI" type="BehaviorModules" minOccurs="0"/>
            </xs:sequence></xs:complexType>
            <xs:complexType name="BodyModule"><xs:choice>
                <xs:element name="ActiveBody" type="ActiveBodyModuleData"/>
            </xs:choice></xs:complexType>
            <xs:complexType name="BehaviorModules"><xs:choice minOccurs="0" maxOccurs="unbounded">
                <xs:element name="Simple" type="SimpleModuleData"/>
            </xs:choice></xs:complexType>
            <xs:complexType name="SimpleModuleData"/>
            <xs:simpleType name="Health">
                <xs:restriction base="SageReal"><xs:minInclusive value="0"/></xs:restriction>
            </xs:simpleType>
            <xs:complexType name="ActiveBodyModuleData">
                <xs:attribute name="MaxHealth" type="Health" use="required"/>
                <xs:attribute name="InitialHealth" type="SageReal" use="optional"/>
                <xs:attribute name="CheerRadius" type="SageReal" use="optional"/>
            </xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    let input = data.join("Mod.xml");
    let compile = |body, hide_warnings| {
        fs::write(
            &input,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                    <GameObject id="Example">{body}</GameObject>
                </AssetDeclaration>"#
            ),
        )
        .unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-static-sdk")
            .arg(&input)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env("BAB_NO_WARNINGS", if hide_warnings { "1" } else { "0" })
            .output()
            .unwrap()
    };

    let optional_issues = r#"<Body><ActiveBody id="Body" MaxHealth="100" InitialHealth="bad"/></Body>
           <Behaviors><Typo id="Unknown"/></Behaviors>"#;
    let valid = compile(optional_issues, false);
    let warnings = String::from_utf8(valid.stderr).unwrap();
    assert!(valid.status.success(), "{warnings}");
    for message in [
        "Invalid value 'bad' for attribute 'InitialHealth'",
        "Unexpected module 'Typo' in 'Behaviors'",
    ] {
        assert!(
            warnings.lines().any(|line| {
                line.starts_with("Warning: ")
                    && line.contains(message)
                    && line.contains("GameObject:Example")
            }),
            "{warnings}"
        );
    }
    assert_eq!(warnings.lines().count(), 2, "{warnings}");
    let path = built.join("mods/example/data/mod.manifest");
    let manifest = fs::read(&path).unwrap();
    let quiet = compile(optional_issues, true);
    assert!(quiet.status.success());
    assert!(quiet.stderr.is_empty());
    assert_eq!(fs::read(path).unwrap(), manifest);

    for (body, message) in [
        ("", "Missing required element 'Body'"),
        ("<Body><Typo/></Body>", "Unexpected module 'Typo' in 'Body'"),
        ("<Body/>", "Missing required entry in 'Body'"),
        (
            r#"<Body><ActiveBody id="Body"/></Body>"#,
            "Missing required attribute 'MaxHealth'",
        ),
        (
            r#"<Body><ActiveBody id="Body" MaxHealth="bad"/></Body>"#,
            "Invalid value 'bad' for attribute 'MaxHealth'",
        ),
        (
            r#"<Body><ActiveBody id="Body" MaxHealth="-1"/></Body>"#,
            "Invalid value '-1' for attribute 'MaxHealth'",
        ),
    ] {
        let failed = compile(body, true);
        let error = String::from_utf8(failed.stderr).unwrap();
        assert!(!failed.status.success());
        assert!(error.contains(message), "{error}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_preserves_references_to_assets_in_commented_includes() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><!-- <Include type="all" source="Media.xml" /> --></Includes>
            <VideoEventList id="intro"><EventList><Movie MovieAsset="unavailable" /></EventList></VideoEventList>
        </AssetDeclaration>"#,
    )
    .unwrap();
    assert!(
        compile_static(&input, &root, &built)
            .err()
            .unwrap()
            .to_string()
            .contains("unresolved reference")
    );
    compile_sdk_static(&input, &root, &built).unwrap();
    let path = built.join("mods/example/data/mod.manifest");
    let bytes = fs::read(&path).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(
        manifest.assets[0].references.iter().collect::<Vec<_>>(),
        [AssetId {
            type_id: binary_asset_builder::hash::fast_hash(b"Video"),
            instance_id: binary_asset_builder::hash::fast_hash(b"unavailable"),
        }]
    );
    check_linked_files(&path, &manifest).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_compiles_all_apt_payload_types_from_a_menu_include() {
    use binary_asset_builder::compile::compile_apt_ui;

    let root = scratch_root();
    let data = root.join("Mods/Test/Data");
    let menu = data.join("MenuGUI");
    let input = data.join("mod.xml");
    let output = root.join("builtmods");
    fs::create_dir_all(&menu).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="all" source="MenuGUI/Menu.xml"/></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        menu.join("Menu.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <AptGeometryData id="Shape" File="Shape.geom" AptID="-3"/>
            <AptDatData id="Menu" File="Menu.dat"/>
            <AptConstData id="Menu" File="Menu.const"/>
            <AptAptData id="Menu" File="Menu.apt"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(menu.join("Shape.geom"), [0x80, 0x81, 0x82]).unwrap();
    fs::write(menu.join("Menu.dat"), [0x83, 0x84]).unwrap();
    fs::write(menu.join("Menu.const"), [0x85]).unwrap();
    fs::write(menu.join("Menu.apt"), [0x86; 5]).unwrap();

    let apt_stream = compile_apt_ui(&input, &root).unwrap();
    compile_sdk_static(&input, &root, &output).unwrap();
    let stream = output.join("mods/test/data/mod");
    for (extension, expected) in [
        ("manifest", apt_stream.manifest),
        ("bin", apt_stream.files.bin),
        ("imp", apt_stream.files.imp),
        ("relo", apt_stream.files.relo),
    ] {
        assert_eq!(
            fs::read(stream.with_extension(extension)).unwrap(),
            expected
        );
    }
}

#[test]
fn sdk_static_orders_assets_by_schema_and_local_dependencies() {
    let root = scratch_root();
    let data = root.join("Mods/Test/Data");
    let schemas = root.join("Schemas/xsd");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:xas="uri:ea.com:eala:asset:schema">
          <xs:simpleType name="CommandReference" xas:refType="LogicCommand">
            <xs:restriction base="AssetReference"/>
          </xs:simpleType>
          <xs:complexType name="UpgradeTemplate"><xs:complexContent>
            <xs:extension base="BaseAssetType"/>
          </xs:complexContent></xs:complexType>
          <xs:complexType name="LogicCommand"><xs:complexContent>
            <xs:extension base="BaseAssetType">
              <xs:attribute name="Upgrade" type="AssetReference" xas:refType="UpgradeTemplate"/>
            </xs:extension>
          </xs:complexContent></xs:complexType>
          <xs:complexType name="LogicCommandSet"><xs:complexContent>
            <xs:extension base="BaseAssetType">
              <xs:sequence><xs:element name="Cmd" type="CommandReference"/></xs:sequence>
            </xs:extension>
          </xs:complexContent></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    let input = data.join("mod.xml");
    fs::write(
        &input,
        include_str!("fixtures/ea-conformance/ordering/mod.xml"),
    )
    .unwrap();
    let output = built.join("mods/test/data/mod.manifest");
    compile_sdk_static(&input, &root, &built).unwrap();
    let bytes = fs::read(&output).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!(manifest.stream_checksum, 0x5e90_5fa5);
    let names: Vec<_> = manifest
        .assets
        .iter()
        .map(|asset| std::str::from_utf8(asset.name).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "UpgradeTemplate:u",
            "LogicCommand:_A",
            "LogicCommand:9A",
            "LogicCommand:a.b",
            "LogicCommand:a_B",
            "LogicCommand:ab",
            "LogicCommand:a-B",
            "LogicCommand:abZ",
            "LogicCommand:aCommand",
            "LogicCommand:Alpha",
            "LogicCommand:BCommand",
            "LogicCommand:zCommand",
            "LogicCommandSet:A",
        ]
    );
    let set = manifest.assets.last().unwrap();
    assert_eq!(
        set.references.iter().collect::<Vec<_>>(),
        [manifest.assets[11].id, manifest.assets[8].id]
    );
    check_linked_files(&output, &manifest).unwrap();

    fs::remove_file(schemas.join("CnC3Types.xsd")).unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let bytes = fs::read(&output).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    let index = |name: &[u8]| {
        manifest
            .assets
            .iter()
            .position(|asset| asset.name == name)
            .unwrap()
    };
    assert!(index(b"LogicCommand:zCommand") < index(b"LogicCommandSet:A"));
    assert!(index(b"LogicCommand:aCommand") < index(b"LogicCommandSet:A"));
    check_linked_files(&output, &manifest).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_builds_nested_source_references_and_resolves_transitive_assets() {
    let root = scratch_root();
    let data = root.join("Mods/Test/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(data.join("libs")).unwrap();
    for (path, contents) in [
        (
            "mod.xml",
            include_str!("fixtures/ea-conformance/nested-source-reference/mod.xml"),
        ),
        (
            "libs/library.xml",
            include_str!("fixtures/ea-conformance/nested-source-reference/libs/library.xml"),
        ),
        (
            "shared.xml",
            include_str!("fixtures/ea-conformance/nested-source-reference/shared.xml"),
        ),
    ] {
        fs::write(data.join(path), contents).unwrap();
    }
    let input = data.join("mod.xml");
    let output = built.join("mods/test/data");
    compile_sdk_static(&input, &root, &built).unwrap();
    assert_eq!(fs::read(output.join("mod.version")).unwrap(), b"\r\n");
    assert!(!output.join("libs/library.version").exists());
    assert!(!output.join("shared.version").exists());
    let mut bytes = Vec::new();
    for (stream, asset, reference) in [
        (
            "mod",
            &b"VideoEventList:Intro"[..],
            Some(&b"mods\\test\\data\\libs\\library.manifest"[..]),
        ),
        (
            "libs/library",
            &b"Video:LibraryVideo"[..],
            Some(&b"mods\\test\\data\\shared.manifest"[..]),
        ),
        ("shared", &b"Video:SharedVideo"[..], None),
    ] {
        let path = output.join(format!("{stream}.manifest"));
        bytes.push(fs::read(&path).unwrap());
        let manifest = Manifest::parse(bytes.last().unwrap()).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert_eq!(manifest.assets[0].name, asset);
        assert_eq!(
            manifest.assets[0].source_file_name,
            format!("DATA:mods/test/data/{stream}.xml").as_bytes()
        );
        assert_eq!(
            manifest
                .referenced_manifests
                .iter()
                .map(|r| r.path)
                .collect::<Vec<_>>(),
            reference.into_iter().collect::<Vec<_>>()
        );
        check_linked_files(&path, &manifest).unwrap();
    }
    let main = Manifest::parse(&bytes[0]).unwrap();
    let leaf = Manifest::parse(&bytes[2]).unwrap();
    assert_eq!(
        main.assets[0].references.iter().collect::<Vec<_>>(),
        [leaf.assets[0].id]
    );
    fs::write(built.join("worldbuilder.manifest"), &bytes[2]).unwrap();
    binary_asset_builder::fix_assets::fix_assets(&output.join("mod.manifest"), &built).unwrap();

    compile_sdk_static(&input, &root, &built).unwrap();
    assert_eq!(fs::read(output.join("mod.manifest")).unwrap(), bytes[0]);

    // Resume with a cached parent stream and a missing transitive manifest.
    fs::remove_file(output.join("shared.manifest")).unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    assert_eq!(fs::read(output.join("shared.manifest")).unwrap(), bytes[2]);
    assert_eq!(fs::read(output.join("mod.manifest")).unwrap(), bytes[0]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_reference_cycle_cannot_publish_partial_streams() {
    let root = scratch_root();
    let data = root.join("mods/test/data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("mod.xml");
    fs::write(
        &input,
        include_str!("fixtures/ea-conformance/source-reference/mod.xml"),
    )
    .unwrap();
    fs::write(
        data.join("library.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="reference" source="mod.xml"/></Includes>
    </AssetDeclaration>"#,
    )
    .unwrap();

    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert!(
        error.to_string().contains("source reference cycle"),
        "{error}"
    );
    assert_eq!(
        fs::read_dir(built.join("mods/test/data")).unwrap().count(),
        0
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_builds_and_fixes_a_mod_with_only_sdk_references() {
    let root = scratch_root();
    let data = root.join("Mods/Test/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&built).unwrap();
    let sdk_xml = root.join("static.xml");
    fs::write(
        &sdk_xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="example" Filename="example" />
        </AssetDeclaration>"#,
    )
    .unwrap();
    let sdk_stream = compile_static(&sdk_xml, &root, &built).unwrap();
    fs::write(built.join("static.manifest"), sdk_stream.manifest).unwrap();
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Tags />
            <Includes><Include type="reference" source="DATA:static.xml" /></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();

    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/test/data");
    let base = output.join("mod.manifest");
    let bytes = fs::read(&base).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert!(manifest.assets.is_empty());
    assert_eq!(manifest.stream_checksum, 0);
    assert_eq!(manifest.referenced_manifests.len(), 1);
    assert_eq!(manifest.referenced_manifests[0].path, b"static.manifest");
    check_linked_files(&base, &manifest).unwrap();

    let fixed = binary_asset_builder::fix_assets::fix_assets(&base, &built).unwrap();
    assert_eq!(fixed.assets, 0);
    assert_eq!(fixed.hashes_fixed, 0);
    assert_eq!(fs::read(base).unwrap(), bytes);
    for name in ["mod_l", "mod_m"] {
        let path = output.join(format!("{name}.manifest"));
        let bytes = fs::read(&path).unwrap();
        let patch = Manifest::parse(&bytes).unwrap();
        assert!(patch.assets.is_empty());
        assert_eq!(patch.referenced_manifests.len(), 1);
        assert!(patch.referenced_manifests[0].is_patch);
        assert_eq!(patch.referenced_manifests[0].path, b"mod.manifest");
        check_linked_files(&path, &patch).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_armor_with_sdk_token_tables_and_absolute_relocations() {
    let root = scratch_root();
    let input = root.join("armor.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <ArmorTemplate id="ProbeArmor" Default="50%"><Armor Damage="GUN" Percent="20%"/></ArmorTemplate>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let entry = &manifest.assets[0];
    assert_eq!(entry.tokenized, Some(1));
    assert_eq!(entry.type_hash, 0x641a_d32e);
    assert_eq!(entry.instance_hash, 0x1970_3ecc);
    let words: Vec<_> = stream.files.bin[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect();
    assert_eq!(&words[..3], &[0xffe8_8740, 0x6458_64f3, 148]);
    assert_eq!(
        &words[37..],
        &[
            0x3f00_0000,
            0x3f80_0000,
            0x3f80_0000,
            0x3f80_0000,
            0x3f80_0000,
            1,
            176,
            21,
            0x3e4c_cccc
        ]
    );
    assert_eq!(&stream.files.relo[4..], &[172, 0, 0, 0, 255, 255, 255, 255]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_xinclude_expands_nested_fragments_before_defines_and_hashing() {
    let root = scratch_root();
    let input = root.join("probe.xml");
    let fragment = root.join("fragments/fragment.xml");
    let video = root.join("fragments/nested/video.xml");
    fs::create_dir_all(video.parent().unwrap()).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xi="http://www.w3.org/2001/XInclude">
            <Defines><Define name="BASE_NAME" value="example"/></Defines>
            <xi:include href="fragments/fragment.xml"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &fragment,
        r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="nested/video.xml" parse="xml"/>"#,
    )
    .unwrap();
    fs::write(
        &video,
        r#"<Video xmlns="uri:ea.com:eala:asset" id="included" Filename="=$BASE_NAME + '_included'"/>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets[0].name, b"Video:included");
    assert_eq!(manifest.assets[0].instance_hash, 0x2d59_0b55);
    assert!(
        stream
            .files
            .bin
            .windows(17)
            .any(|bytes| bytes == b"example_included\0")
    );

    fs::write(
        &video,
        r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="../fragment.xml"/>"#,
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(error.to_string().contains("XInclude cycle"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_xpointer_child_selection_matches_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xpointer-videos");
    let stream = compile_static(&root.join("probe.xml"), &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let oracle =
        Manifest::parse(include_bytes!("fixtures/xpointer-videos/probe.manifest")).unwrap();
    assert_eq!(manifest.assets.len(), 2);
    let mut bin = &stream.files.bin[4..];
    let mut relo = &stream.files.relo[4..];
    for (actual, expected) in manifest.assets.iter().zip(oracle.assets) {
        assert_eq!(actual.name, expected.name);
        assert_eq!(actual.type_hash, expected.type_hash);
        assert_eq!(actual.instance_hash, expected.instance_hash);
        let asset: &[u8] = match actual.name {
            b"Video:One" => include_bytes!("fixtures/xpointer-videos/one.asset"),
            b"Video:Two" => include_bytes!("fixtures/xpointer-videos/two.asset"),
            name => panic!("unexpected selected asset {name:?}"),
        };
        let (payload, relocations) = asset[32..].split_at(expected.chunk_sizes.instance as usize);
        assert_eq!(&bin[..payload.len()], payload);
        assert_eq!(&relo[..relocations.len()], relocations);
        bin = &bin[payload.len()..];
        relo = &relo[relocations.len()..];
    }
    assert!(bin.is_empty() && relo.is_empty());
}

#[test]
fn nested_xpointer_bases_are_relative_to_the_including_document() {
    let root = scratch_root();
    copy_bundled_sdk_schema(Path::new(env!("CARGO_MANIFEST_DIR")), &root);
    let fragments = root.join("Fragments");
    let world_builder = root.join("WorldBuilder");
    fs::create_dir(&fragments).unwrap();
    fs::create_dir(&world_builder).unwrap();
    fs::write(
        fragments.join("nested-states.xml"),
        r#"<Fragment xmlns="uri:ea.com:eala:asset"><AnimationState ParseCondStateType="PARSE_DEFAULT" /></Fragment>"#,
    )
    .unwrap();
    fs::write(
        fragments.join("nested.xml"),
        r#"<Fragment xmlns="uri:ea.com:eala:asset" xmlns:xi="http://www.w3.org/2001/XInclude">
          <ScriptedModelDraw id="ModuleTag_Nested">
            <xi:include href="nested-states.xml" xpointer="xmlns(n=uri:ea.com:eala:asset) xpointer(/n:Fragment/child::*)"/>
          </ScriptedModelDraw>
        </Fragment>"#,
    )
    .unwrap();
    let entry = world_builder.join("IncludeHash.xml");
    fs::write(
        &entry,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xi="http://www.w3.org/2001/XInclude">
          <GameObject id="Base"><Body><ActiveBody id="ModuleTag_Body" MaxHealth="100"/></Body></GameObject>
          <GameObject id="NestedRel" inheritFrom="Base">
            <Draws>
              <xi:include href="../Fragments/nested.xml" xpointer="xmlns(n=uri:ea.com:eala:asset) xpointer(/n:Fragment/child::*)"/>
            </Draws>
          </GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let output = compile_static(&entry, &root, &root).unwrap();
    let manifest = Manifest::parse(&output.manifest).unwrap();
    assert_eq!(
        manifest
            .assets
            .iter()
            .find(|asset| asset.name == b"GameObject:NestedRel")
            .unwrap()
            .instance_hash,
        0xfcf2_06f0
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_xinclude_expands_only_the_selected_fallback_and_text() {
    let root = scratch_root();
    let input = root.join("probe.xml");
    fs::write(
        root.join("videos.xml"),
        r#"<Fragment xmlns="uri:ea.com:eala:asset">
            <Video id="First" Filename="first.bik"/>
            <Video id="Second" Filename="second.bik"/>
        </Fragment>"#,
    )
    .unwrap();
    fs::write(root.join("command.txt"), "Command_Test").unwrap();
    let command = "Command_Test"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    fs::write(root.join("be-command.txt"), command).unwrap();
    let compile = |body: &str| {
        fs::write(
            &input,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xi="http://www.w3.org/2001/XInclude">
                    <LogicCommand id="Command_Test" Type="ATTACK_MOVE"/>
                    {body}
                </AssetDeclaration>"#
            ),
        )
        .unwrap();
        compile_static(&input, &root, &root).unwrap()
    };
    let expanded = compile(
        r#"<xi:include href="missing.xml">
                <xi:fallback>
                    <xi:include href="videos.xml" xpointer="xmlns(n=uri:ea.com:eala:asset) xpointer(/n:Fragment/n:Video[2])">
                        <xi:fallback><xi:include href="unused.xml"/></xi:fallback>
                    </xi:include>
                </xi:fallback>
            </xi:include>
            <LogicCommandSet id="Commands">
                <Cmd><xi:include href="command.txt" parse="text"/></Cmd>
                <Cmd><xi:include href="be-command.txt" parse="text" encoding="UTF-16BE"/></Cmd>
                <Cmd><xi:include href="command.txt" parse="text" encoding="unsupported"><xi:fallback>Command_Test</xi:fallback></xi:include></Cmd>
            </LogicCommandSet>"#,
    );
    let literal = compile(
        r#"<Video id="Second" Filename="second.bik" xml:base="videos.xml"/>
            <LogicCommandSet id="Commands">
                <Cmd>Command_Test</Cmd><Cmd>Command_Test</Cmd><Cmd>Command_Test</Cmd>
            </LogicCommandSet>"#,
    );
    assert_eq!(expanded.manifest, literal.manifest);
    assert_eq!(expanded.files.bin, literal.files.bin);
    assert_eq!(expanded.files.imp, literal.files.imp);
    assert_eq!(expanded.files.relo, literal.files.relo);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_animation_script_line_endings_match_ea() {
    let root = scratch_root();
    let input = root.join("probe.xml");
    let script = "\r\n        local code = 42\r\n        return code\r\n      ";
    let draw = |script: &str| {
        format!(
            r#"<ScriptedModelDraw id="ModuleTag_Draw"><AnimationState StateName="STATE_Idle" ParseCondStateType="PARSE_NORMAL"><Script>{script}</Script></AnimationState></ScriptedModelDraw>"#
        )
    };
    for (fragment, hash) in [
        (None, 0x1649_ffb3),
        (Some("crlffragment.xml"), 0x7d44_d321),
        (Some("cdatafragment.xml"), 0xfd4f_5604),
    ] {
        let draw_xml = if let Some(fragment) = fragment {
            let fragment_script = if fragment == "cdatafragment.xml" {
                format!("<![CDATA[{script}]]>")
            } else {
                script.to_owned()
            };
            fs::write(
                root.join(fragment),
                format!(
                    r#"<Fragment xmlns="uri:ea.com:eala:asset">{}</Fragment>"#,
                    draw(&fragment_script)
                ),
            )
            .unwrap();
            format!(
                r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="{fragment}" xpointer="xmlns(n=uri:ea.com:eala:asset) xpointer(/n:Fragment/child::*)"/>"#
            )
        } else {
            draw(script)
        };
        fs::write(
            &input,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><GameObject id="Probe"><Draws>{draw_xml}</Draws><Body><ActiveBody id="ModuleTag_Body"/></Body></GameObject></AssetDeclaration>"#
            ),
        )
        .unwrap();

        let stream = compile_static(&input, &root, &root).unwrap();
        let manifest = Manifest::parse(&stream.manifest).unwrap();
        assert_eq!(manifest.assets[0].instance_hash, hash);
        let expected = if fragment.is_some() {
            script.to_owned()
        } else {
            script.replace("\r\n", "\n")
        };
        assert!(
            stream
                .files
                .bin
                .windows(expected.len())
                .any(|bytes| bytes == expected.as_bytes())
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_expressions_use_transitive_defines_and_explicit_overrides() {
    let root = scratch_root();
    let defs = root.join("defs.xml");
    let scope = root.join("scope.xml");
    let input = root.join("Mod.xml");
    fs::write(
        &defs,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Defines>
                <Define name="DISTANCE" value="200"/>
                <Define name="MARGIN" value="30"/>
                <Define name="LABEL" value="repair drone"/>
            </Defines>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &scope,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="instance" source="defs.xml"/></Includes>
            <Defines>
                <Define name="MARGIN" override="true" value="40"/>
                <Define name="SIZE" value="= ($DISTANCE * 2) + $MARGIN"/>
            </Defines>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let source = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="all" source="scope.xml"/></Includes>
        <Video id="shadow" Filename="=$SIZE"/>
        <Video id="label" Filename='=$LABEL + &quot; &apos;preview&apos; &amp; details&quot;'/>
        <Video id="numeric" Filename="= round(3.5) + (5 % 2) + (1 &lt;= 2 and 1 != 0) + 1 / 3"/>
    </AssetDeclaration>"#;
    fs::write(&input, source).unwrap();
    let evaluated = compile_static(&input, &root, &root).unwrap();
    let literal = source
        .replace("=$SIZE", "440")
        .replace(
            "=$LABEL + &quot; &apos;preview&apos; &amp; details&quot;",
            "repair drone &apos;preview&apos; &amp; details",
        )
        .replace(
            "= round(3.5) + (5 % 2) + (1 &lt;= 2 and 1 != 0) + 1 / 3",
            "6.33333333333333",
        );
    fs::write(&input, literal).unwrap();
    let expected = compile_static(&input, &root, &root).unwrap();
    assert_eq!(evaluated.manifest, expected.manifest);
    assert_eq!(evaluated.files.bin, expected.files.bin);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_expressions_do_not_use_defines_from_sibling_documents() {
    let root = scratch_root();
    fs::write(
        root.join("left.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Defines><Define name="LEFT" value="30"/></Defines>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("right.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="isolated" Filename="=$LEFT"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let input = root.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="all" source="left.xml"/>
                <Include type="all" source="right.xml"/>
            </Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_static(&input, &root, &root)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("right.xml"));
    assert!(error.contains("unknown define $LEFT"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_includes_resolve_trailing_periods_like_ea() {
    let root = scratch_root();
    let input = root.join("Mod.xml");
    let child = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Video id="example" Filename="example"/>
    </AssetDeclaration>"#;
    fs::write(root.join("Child.xml"), child).unwrap();
    let compile = |source| {
        fs::write(
            &input,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                    <Includes><Include type="all" source="{source}"/></Includes>
                </AssetDeclaration>"#,
            ),
        )
        .unwrap();
        compile_static(&input, &root, &root).unwrap()
    };
    let plain = compile("Child.xml");
    assert_eq!(Manifest::parse(&plain.manifest).unwrap().assets.len(), 1);
    for source in ["Child.xml.", "DATA:Child.xml."] {
        let dotted = compile(source);
        assert_eq!(dotted.manifest, plain.manifest);
        assert_eq!(dotted.files.bin, plain.files.bin);
        assert_eq!(dotted.files.imp, plain.files.imp);
        assert_eq!(dotted.files.relo, plain.files.relo);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_includes_accept_empty_legacy_w3x_placeholders() {
    let root = scratch_root();
    let input = root.join("Mod.xml");
    let placeholder = root.join("Placeholder.w3x");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="all" source="Placeholder.w3x"/></Includes>
            <Video id="example" Filename="example"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(&placeholder, "<AssetDeclaration></AssetDeclaration>").unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(manifest.assets[0].name, b"Video:example");

    fs::write(
        &placeholder,
        "<AssetDeclaration><Unknown/></AssetDeclaration>",
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("expected a SAGE AssetDeclaration root")
    );
    fs::remove_file(placeholder).unwrap();
    fs::remove_file(input).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn static_art_includes_accept_only_empty_namespace_free_xml_placeholders() {
    let root = scratch_root();
    let input = root.join("Mod.xml");
    let art = root.join("Art");
    fs::create_dir(&art).unwrap();
    let placeholder = art.join("beam.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="all" source="ART:./beam.xml"/></Includes>
            <Video id="example" Filename="example"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(&placeholder, r#"<?xml version="1.0"?><AssetDeclaration />"#).unwrap();

    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(manifest.assets[0].name, b"Video:example");
    assert!(compile_static(&placeholder, &root, &root).is_err());

    fs::write(
        &placeholder,
        "<AssetDeclaration><Unknown/></AssetDeclaration>",
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("expected a SAGE AssetDeclaration root")
    );

    fs::remove_file(placeholder).unwrap();
    fs::remove_file(input).unwrap();
    fs::remove_dir(art).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn sdk_builds_resolve_base_manifests_under_sagexml() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let global = data.join("AdditionalMaps");
    let built = root.join("BuiltMods");
    let nested = built.join("sagexml");
    fs::create_dir_all(&global).unwrap();
    fs::create_dir_all(&nested).unwrap();
    let stock_xml = root.join("static.xml");
    fs::write(
        &stock_xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <OnDemandTextureImage id="Giles"><Dimensions/><Coords/><TextureDimensions/></OnDemandTextureImage>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = compile_static(&stock_xml, &root, &built).unwrap();
    let mission = r#"<MissionTemplate id="Allies_1">
            <AICommander Faction="Allies" Portrait="Giles"/>
            <IntroMovie FileName="Intro"/>
        </MissionTemplate>"#;
    let other_mission = mission.replace("Allies_1", "OtherMission");
    let campaign = r#"<CampaignTemplate id="Campaign">
        <Mission>Allies_1</Mission>
        <Mission>OtherMission</Mission>
        <FinalMovie FileName="Final"/>
        <AlternateFinalMovie FileName="Alt"/>
    </CampaignTemplate>"#;
    fs::write(
        global.join("MapMetaData_Campaign.xml"),
        format!(r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">{campaign}{other_mission}{mission}</AssetDeclaration>"#),
    )
    .unwrap();
    let compile_global = |silence| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-global-sdk")
            .arg(&global)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env("BAB_NO_WARNINGS", if silence { "1" } else { "0" })
            .output()
            .unwrap();
        let warnings = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{warnings}");
        warnings
    };
    let warnings = compile_global(false);
    assert_eq!(warnings.lines().count(), 1, "{warnings}");
    assert!(warnings.contains("Unknown asset 'OnDemandTextureImage:Giles' referenced from 'MissionTemplate:Allies_1' in 'file://"), "{warnings}");
    assert!(compile_global(true).is_empty());

    let primary = built.join("static.manifest");
    fs::write(&primary, &stock.manifest).unwrap();
    assert_eq!(compile_global(false), warnings);
    let output = built.join("mods/example/data/additionalmaps/mapmetadata_campaign.manifest");
    let expected = fs::read(&output).unwrap();
    fs::rename(primary, nested.join("static.manifest")).unwrap();
    assert_eq!(compile_global(false), warnings);
    assert_eq!(fs::read(output).unwrap(), expected);

    let input = data.join("Mod.xml");
    fs::write(
        &input,
        format!(
            r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                <Includes><Include type="reference" source="DATA:static.xml"/></Includes>
                {mission}
            </AssetDeclaration>"#
        ),
    )
    .unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let manifest = fs::read(built.join("mods/example/data/mod.manifest")).unwrap();
    let manifest = Manifest::parse(&manifest).unwrap();
    assert_eq!(manifest.referenced_manifests[0].path, b"static.manifest");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn sdk_static_compiles_linked_mod_sources_and_references() {
    let root = scratch_root();
    let sdk = root.join("RA3 MOD SDK");
    let mod_dir = sdk.join("Mods/Reborn");
    let data = mod_dir.join("Data");
    let input = data.join("mod.xml");
    fs::create_dir_all(data.join("System")).unwrap();
    fs::create_dir_all(mod_dir.join("Art/CA")).unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="reference" source="DATA:System/Library.xml"/>
                <Include type="all" source="ART:CameraVideo.xml"/>
            </Includes>
            <VideoEventList id="Intro"><EventList><Movie MovieAsset="LibraryVideo"/></EventList></VideoEventList>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        data.join("System/Library.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="LibraryVideo" Filename="library.bik"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let art = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Video id="CameraVideo" Filename="camera.bik"/>
    </AssetDeclaration>"#;
    fs::write(mod_dir.join("Art/CA/CameraVideo.xml"), art).unwrap();
    let regular_output = root.join("regular");
    compile_sdk_static(&input, &sdk, &regular_output).unwrap();

    let redirected = root.join("OneDrive/CNC Files/Reborn");
    fs::create_dir_all(redirected.parent().unwrap()).unwrap();
    fs::rename(&mod_dir, &redirected).unwrap();
    junction(&mod_dir, &redirected);
    let linked_output = root.join("linked");
    compile_sdk_static(&input, &sdk.join("."), &linked_output).unwrap();
    for stream in ["mod", "system/library"] {
        for extension in ["manifest", "bin", "imp", "relo"] {
            let relative = format!("mods/reborn/data/{stream}.{extension}");
            assert_eq!(
                fs::read(linked_output.join(&relative)).unwrap(),
                fs::read(regular_output.join(&relative)).unwrap(),
            );
        }
    }

    let external = root.join("external");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("CameraVideo.xml"), art).unwrap();
    fs::rename(mod_dir.join("Art/CA"), mod_dir.join("Art/original")).unwrap();
    junction(&mod_dir.join("Art/CA"), &external);
    assert!(
        compile_sdk_static(&input, &sdk, &linked_output)
            .unwrap_err()
            .to_string()
            .contains("path lies outside the data root")
    );
    fs::remove_dir(mod_dir.join("Art/CA")).unwrap();
    fs::remove_dir(mod_dir).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn sdk_global_preserves_output_layout_through_a_linked_mod() {
    let root = scratch_root();
    let sdk = root.join("RA3 MOD SDK");
    let mod_dir = sdk.join("Mods/Reborn");
    let additional_maps = mod_dir.join("Data/AdditionalMaps");
    let output = sdk.join("builtmods");
    fs::create_dir_all(additional_maps.join("fragments")).unwrap();
    fs::create_dir_all(mod_dir.join("Data/System")).unwrap();
    fs::write(
        mod_dir.join("Data/System/CameraSettings.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <CameraSettings id="RebornCamera"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        additional_maps.join("MapMetaData_Colors.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="all" source="DATA:AdditionalMaps/fragments/colors.xml"/>
                <Include type="all" source="DATA:System/CameraSettings.xml"/>
            </Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let colors = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <MultiplayerColor id="ColorPurple">
            <RGBColor R="125" G="25" B="200" A="255"/>
            <RGBNightColor R="125" G="25" B="200" A="255"/>
            <TooltipName>Color:Purple</TooltipName>
            <AvailableInMetaGame>true</AvailableInMetaGame>
        </MultiplayerColor>
    </AssetDeclaration>"#;
    fs::write(additional_maps.join("fragments/colors.xml"), colors).unwrap();
    compile_sdk_global(&additional_maps, &sdk, &output).unwrap();
    let stream = ["manifest", "bin", "imp", "relo", "version"].map(|ext| {
        output.join(format!(
            "mods/reborn/data/additionalmaps/mapmetadata_colors.{ext}"
        ))
    });
    let expected = stream.each_ref().map(|path| fs::read(path).unwrap());
    let manifest = Manifest::parse(&expected[0]).unwrap();
    assert!(manifest.assets.iter().any(|asset| {
        asset.name == b"CameraSettings:RebornCamera"
            && asset.source_file_name == b"DATA:mods/reborn/data/system/camerasettings.xml"
    }));

    let redirected = root.join("OneDrive/CNC Files/Reborn");
    fs::create_dir_all(redirected.parent().unwrap()).unwrap();
    fs::rename(&mod_dir, &redirected).unwrap();
    junction(&mod_dir, &redirected);
    compile_sdk_global(&additional_maps, &sdk, &output).unwrap();
    assert_eq!(
        stream.each_ref().map(|path| fs::read(path).unwrap()),
        expected
    );

    assert!(
        compile_sdk_global(&redirected.join("Data/AdditionalMaps"), &sdk, &output)
            .unwrap_err()
            .to_string()
            .contains("input lies outside the SDK")
    );
    let external = root.join("external");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("colors.xml"), colors).unwrap();
    fs::rename(
        additional_maps.join("fragments"),
        additional_maps.join("original"),
    )
    .unwrap();
    junction(&additional_maps.join("fragments"), &external);
    assert!(
        compile_sdk_global(&additional_maps, &sdk, &output)
            .unwrap_err()
            .to_string()
            .contains("path lies outside the data root")
    );
    assert_eq!(
        stream.each_ref().map(|path| fs::read(path).unwrap()),
        expected
    );
    fs::remove_dir(additional_maps.join("fragments")).unwrap();
    fs::remove_dir(mod_dir).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_global_stable_sorts_assets_with_sdk_schema() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data/AdditionalMaps");
    let schemas = root.join("Schemas/xsd");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
    )
    .unwrap();
    fs::write(
        data.join("MapMetaData_Ordering.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <HealthBarSettings id="Bars" DefaultHealthBar="Short"/>
            <HealthBarTemplate id="Short" Length="20"/>
            <CameraSettings id="ProbeCamera"/>
            <AudioFile id="Voice" File="Voice.wav" PCCompression="NONE"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        data.join("Voice.wav"),
        include_bytes!("fixtures/audio-pcm/audio-file-probe.wav"),
    )
    .unwrap();

    compile_sdk_global(&data, &root, &built).unwrap();

    let bytes =
        fs::read(built.join("mods/example/data/additionalmaps/mapmetadata_ordering.manifest"))
            .unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    let names: Vec<_> = manifest.assets.iter().map(|asset| asset.name).collect();
    assert_eq!(
        names,
        [
            b"AudioFile:Voice".as_slice(),
            b"CameraSettings:ProbeCamera",
            b"HealthBarTemplate:Short",
            b"HealthBarSettings:Bars",
        ]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_global_compiles_multiplayer_colors_with_the_sdk_layout() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data/AdditionalMaps");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("MapMetaData_Colors.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <MultiplayerColor id="ColorPurple">
                <RGBColor R="125" G="25" B="200" A="255"/>
                <RGBNightColor R="125" G="25" B="200" A="255"/>
                <TooltipName>Color:Purple</TooltipName>
                <AvailableInMetaGame>true</AvailableInMetaGame>
            </MultiplayerColor>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(data.join("Unrelated.xml"), "not an asset stream").unwrap();
    compile_sdk_global(&data, &root, &built).unwrap();
    let output = built.join("mods/example/data/additionalmaps");
    let manifest = fs::read(output.join("mapmetadata_colors.manifest")).unwrap();
    let manifest = Manifest::parse(&manifest).unwrap();
    assert_eq!(manifest.assets[0].instance_hash, 0xa678_aae6);
    let binary = fs::read(output.join("mapmetadata_colors.bin")).unwrap();
    assert_eq!(
        &binary[4..],
        b"\0\0\0\0\xc8\x19\x7d\xff\0\0\0\0\xc8\x19\x7d\xff\x0c\0\0\0\x1c\0\0\0\x01\0\0\0Color:Purple\0\0\0\0"
    );
    let relocations = fs::read(output.join("mapmetadata_colors.relo")).unwrap();
    assert_eq!(&relocations[4..], &[20, 0, 0, 0, 255, 255, 255, 255]);

    // A failed batch must keep the previous output and report its first error.
    for name in ["MapMetaData_FirstError.xml", "MapMetaData_SecondError.xml"] {
        fs::write(data.join(name), "<Invalid/>").unwrap();
    }
    let compile = |workers: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-global-sdk")
            .arg(&data)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&built)
            .env("BAB_ASSET_WORKERS", workers)
            .output()
            .unwrap()
    };
    let serial = compile("1");
    let parallel = compile("4");
    assert!(!serial.status.success());
    assert_eq!(serial.status, parallel.status);
    assert_eq!(serial.stdout, parallel.stdout);
    assert_eq!(serial.stderr, parallel.stderr);
    assert!(
        String::from_utf8(serial.stderr)
            .unwrap()
            .contains("MapMetaData_FirstError.xml")
    );
    assert_eq!(
        fs::read(output.join("mapmetadata_colors.bin")).unwrap(),
        binary
    );
    assert!(!output.join("mapmetadata_firsterror.manifest").exists());
    assert!(!output.join(".rust-streams").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn path_music_event_uses_ea_zero_handle_for_missing_header_or_id() {
    let root = scratch_root();
    let xml = root.join("pathmusic-missing-header.xml");
    fs::write(root.join("present.h"), b"#define PATH_EVENT_Other 0x19\r\n").unwrap();
    for (id, header, instance_hash) in [
        ("ProbeMissing", "missing.h", 0x9cfe_6efd),
        ("ProbePresent", "present.h", 0x6fe6_1ffe),
    ] {
        fs::write(
            &xml,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
                    <PathMusicEvent id="{id}" PathfinderEventHeader="{header}"/>
                </AssetDeclaration>"#
            ),
        )
        .unwrap();
        let output = compile_static(&xml, &root, &root).unwrap();
        let manifest = Manifest::parse(&output.manifest).unwrap();
        assert_eq!(manifest.assets[0].instance_hash, instance_hash);
        assert_eq!(
            &output.files.bin[4..],
            &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
        );
        assert_eq!(output.files.relo.len(), 4);
        assert_eq!(output.files.imp.len(), 4);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_global_publishes_inherited_music_events_and_track_data() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data/AdditionalMaps");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("events.h"),
        "#define PATH_EVENT_Intro 0x1234\n#define PATH_TRACK_Song 0x5678\n",
    )
    .unwrap();
    fs::write(data.join("song.mus"), b"test track bytes").unwrap();
    fs::write(
        data.join("base.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <PathMusicEvent id="Base" PathfinderEventHeader="events.h"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        data.join("mapmetadata_music.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="instance" source="base.xml"/></Includes>
            <PathMusicEvent id="Intro" inheritFrom="PathMusicEvent:Base"/>
            <PathMusicTrack id="Song" File="song.mus" Type="MAIN" PathfinderTrackHeader="events.h"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    compile_sdk_global(&data, &root, &built).unwrap();
    let output = built.join("mods/example/data/additionalmaps");
    let manifest = fs::read(output.join("mapmetadata_music.manifest")).unwrap();
    let manifest = Manifest::parse(&manifest).unwrap();
    let [event, track] = manifest.assets.as_slice() else {
        panic!("expected the inherited event and track");
    };
    assert_eq!(event.name, b"PathMusicEvent:Intro");
    assert_eq!(track.name, b"PathMusicTrack:Song");
    let binary = fs::read(output.join("mapmetadata_music.bin")).unwrap();
    assert_eq!(&binary[8..12], &0x1234_u32.to_le_bytes());
    let cdata = output.join("mapmetadata_music/cdata");
    let files: Vec<_> = fs::read_dir(&cdata)
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(fs::read(&files[0]).unwrap(), b"test track bytes");

    fs::write(data.join("song.mus"), b"new track").unwrap();
    compile_sdk_global(&data, &root, &built).unwrap();
    assert!(!files[0].exists());
    assert_eq!(fs::read_dir(&cdata).unwrap().count(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_campaign_movies_and_missions_with_unused_defines() {
    let root = scratch_root();
    let xml = root.join("campaign.xml");
    let document = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Defines><Define name="Unused" value="Example"/></Defines>
        <CampaignEnumerator id="campaigns"><Campaign>campaign</Campaign></CampaignEnumerator>
        <CampaignTemplate id="campaign">
            <Mission>mission</Mission>
            <FinalMovie FileName="Final"/>
            <AlternateFinalMovie FileName="Alternate"/>
        </CampaignTemplate>
        <MissionTemplate id="mission">
            <Prerequisite>0</Prerequisite>
            <AICommander Faction="Japan"/>
            <IntroMovie FileName="Intro"/>
        </MissionTemplate>
    </AssetDeclaration>"#;
    fs::write(&xml, document).unwrap();
    let stream = compile_static(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [mission, campaign, enumerator] = manifest.assets.as_slice() else {
        panic!("expected the mission, campaign and campaign enumerator");
    };
    assert_eq!(mission.name, b"MissionTemplate:mission");
    assert_eq!(campaign.references.iter().next(), Some(mission.id));
    assert_eq!(enumerator.references.iter().next(), Some(campaign.id));
    assert_eq!(&stream.files.bin[4 + 176..4 + 184], b"Intro\0\0\0");

    fs::write(
        &xml,
        document.replace("FileName=\"Intro\"", "FileName=\"=Unused\""),
    )
    .unwrap();
    let error = compile_static(&xml, &root, &root).err().unwrap();
    assert!(error.to_string().contains("XML expression at"));
    assert!(error.to_string().contains("expected a 32-bit integer"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn resolves_sdk_art_buckets_and_mod_audio_paths() {
    let root = scratch_root();
    let data = root.join("Mods/Example/Data");
    let art = root.join("Mods/Example/Art/bo");
    let audio = root.join("Mods/Example/Audio/vo");
    for directory in [&data, &art, &audio] {
        fs::create_dir_all(directory).unwrap();
    }
    let input = data.join("Mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes>
                <Include type="all" source="ART:box.w3x"/>
                <Include type="all" source="Audio:vo/dialog.xml"/>
            </Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        art.join("box.w3x"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DCollisionBox id="box">
                <Center X="0" Y="0" Z="0"/>
                <Extent X="1" Y="1" Z="1"/>
            </W3DCollisionBox>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        audio.join("dialog.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="dialog" Filename="dialog" />
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 2);
    assert_eq!(
        manifest.assets[0].source_file_name,
        b"DATA:mods/example/audio/vo/dialog.xml"
    );
    assert_eq!(
        manifest.assets[1].source_file_name,
        b"DATA:mods/example/art/bo/box.w3x"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn emits_only_referenced_assets_from_instance_includes() {
    let root = scratch_root();
    let input = root.join("mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="instance" source="library.xml"/></Includes>
            <VideoEventList id="intro">
                <EventList><Movie MovieAsset="selected"/></EventList>
            </VideoEventList>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("library.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="all" source="videos.xml"/></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("videos.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="selected" Filename="test"/>
            <Video id="unused" Filename="test"/>
            <Unsupported id="unused"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [video, events] = manifest.assets.as_slice() else {
        panic!("expected the video event and its referenced video");
    };
    assert_eq!(video.name, b"Video:selected");
    assert_eq!(video.source_file_name, b"DATA:videos.xml");
    assert_eq!(events.references.iter().next(), Some(video.id));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_hotkeys_with_sdk_slot_order_and_import_indices() {
    let root = scratch_root();
    let input = root.join("hotkeys.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <HotKeySlot id="Slot10" Name="Slot10"/>
            <HotKeySlot id="Slot1_Mod" Name="Slot1"/>
            <MappableKey id="KEY_F1" KeyDef="KEY_F1"/>
            <DefaultHotKeys id="Default">
                <Map><HotKey Slot="Slot1_Mod" Key="KEY_F1" Modifiers="ALT"/></Map>
            </DefaultHotKeys>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [first, second, key, defaults] = manifest.assets.as_slice() else {
        panic!("expected two slots, a key and a default hotkey map");
    };
    assert_eq!(first.name, b"HotKeySlot:Slot1_Mod");
    assert_eq!(second.name, b"HotKeySlot:Slot10");
    assert_eq!(
        defaults.references.iter().collect::<Vec<_>>(),
        [first.id, key.id]
    );
    let start = stream.files.bin.len() - defaults.chunk_sizes.instance as usize;
    let words = stream.files.bin[start..].as_chunks::<4>().0;
    assert_eq!(words, [0_u32, 1, 12, 1, 2, 2].map(u32::to_le_bytes));
    assert_eq!(
        &stream.files.imp[4..],
        [12_u32, 16, u32::MAX].map(u32::to_le_bytes).as_flattened()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_video_with_the_ra3_sdk_hash_and_binary_layout() {
    let root = scratch_root();
    let xml = root.join("video.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
    <Video id="ui_archemaiden" Filename="ui_archemaiden" Volume="105" />
</AssetDeclaration>"#,
    )
    .unwrap();
    let result = compile_static(&xml, &root, &root);
    fs::remove_file(xml).unwrap();
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [asset] = manifest.assets.as_slice() else {
        panic!("expected one compiled Video asset");
    };
    // The EA SDK compiled this same declaration with these IDs and instance hash.
    assert_eq!(asset.id.type_id, 0x2302_36f6);
    assert_eq!(asset.id.instance_id, 0x7d92_3ff4);
    assert_eq!(asset.type_hash, 0x8433_efa6);
    assert_eq!(asset.instance_hash, 0x1ced_a7e2);
    assert_eq!(asset.chunk_sizes.instance, 56);
    assert_eq!(
        &stream.files.bin[4 + 28..],
        b"ui_archemaiden\0\0No Comment\0\0"
    );
    assert_eq!(
        &stream.files.relo[4..],
        &[8, 0, 0, 0, 16, 0, 0, 0, 255, 255, 255, 255]
    );
    assert_eq!(stream.files.imp.len(), 4);
}

#[test]
fn compiles_a_video_with_an_explicitly_empty_filename() {
    let root = scratch_root();
    let xml = root.join("video.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Video id="EALogoMovie" Filename="" />
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let asset = &manifest.assets[0];
    assert_eq!(asset.instance_hash, 0x84d1_dd89);
    assert_eq!(asset.chunk_sizes.instance, 44);
    assert_eq!(&stream.files.bin[4 + 28..], b"\0\0\0\0No Comment\0\0");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_multiplayer_game_rules_with_the_sdk_layout() {
    let root = scratch_root();
    let xml = root.join("rules.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <MpGameRules id="TheMpGameRules">
                <SkirmishStartCash LoCash="10000" HiCash="1000000"
                    ChoiceStepAmount="10000" DefaultChoiceIndex="1"/>
            </MpGameRules>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [asset] = manifest.assets.as_slice() else {
        panic!("expected one MpGameRules asset");
    };
    assert_eq!(asset.type_hash, 0x34d9_1648);
    assert_eq!(asset.instance_hash, 0xd239_7a1c);
    assert_eq!(
        &stream.files.bin[4..],
        [0_u32, 5, 10000, 1000000, 10000, 1]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    assert_eq!(stream.files.imp.len(), 4);
    assert_eq!(stream.files.relo.len(), 4);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_standalone_ai_personality_and_hashes_its_default_portrait_reference() {
    let root = scratch_root();
    let xml = root.join("personality.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <AIPersonalityDefinition id="base" PersonalityType="Sample">
                <CountAsStructureForBuildPurposesFilter />
            </AIPersonalityDefinition>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let asset = &manifest.assets[0];
    assert_eq!(asset.type_hash, 0xcb3c_9d2b);
    assert_eq!(asset.instance_hash, 0x3eab_387e);
    assert_eq!(asset.chunk_sizes.instance, 520);
    assert_eq!(asset.references.iter().len(), 0);
    let payload = &stream.files.bin[4..];
    assert_eq!(&payload[224..228], &0x97a0_e672_u32.to_le_bytes());
    assert_eq!(&payload[512..], b"Sample\0\0");
    assert_eq!(&stream.files.relo[4..], &[8, 0, 0, 0, 255, 255, 255, 255]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_health_bar_imports_and_weak_object_filters() {
    let root = scratch_root();
    let xml = root.join("health.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <HealthBarSettings id="bars" DefaultHealthBar="small">
                <ObjectMapping HealthBar="small">
                    <ObjectFilter Rule="ANY" Include="INFANTRY">
                        <IncludeThing>SampleObject</IncludeThing>
                    </ObjectFilter>
                </ObjectMapping>
            </HealthBarSettings>
            <HealthBarTemplate id="small" Length="20"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [template, settings] = manifest.assets.as_slice() else {
        panic!("expected health bar template and settings");
    };
    assert_eq!(
        settings.references.iter().collect::<Vec<_>>(),
        [template.id, template.id]
    );
    let payload = &stream.files.bin[4 + 8..];
    assert_eq!(
        &payload[..20],
        [0_u32, 1, 1, 16, 2].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(&payload[36..40], &(1_u32 << 10).to_le_bytes());
    assert_eq!(
        &payload[116..124],
        [1_u32, 132].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(
        &stream.files.relo[4..],
        [12_u32, 120, u32::MAX].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(
        &stream.files.imp[4..],
        [4_u32, 16, u32::MAX].map(u32::to_le_bytes).as_flattened()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn game_objects_encode_custom_health_bar_weak_references() {
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:complexType name="GameObject">
                <xs:sequence><xs:element name="Body" type="Body"/></xs:sequence>
                <xs:attribute name="HealthBar" type="HealthBarTemplateWeakRef"/>
            </xs:complexType>
            <xs:complexType name="Body">
                <xs:sequence><xs:element name="ActiveBody" type="ActiveBody"/></xs:sequence>
            </xs:complexType>
            <xs:complexType name="ActiveBody"/>
        </xs:schema>"#,
    )
    .unwrap();
    let input = root.join("mod.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <HealthBarTemplate id="AntennaBars_42" Length="140"/>
            <GameObject id="Base" HealthBar="AntennaBars_42">
                <Body><ActiveBody id="BodyTag"/></Body>
            </GameObject>
            <GameObject id="Inherited" inheritFrom="Base"/>
            <GameObject id="Override" inheritFrom="Base" HealthBar="Another_Bar"/>
            <GameObject id="Blank" inheritFrom="Base" HealthBar=""/>
            <GameObject id="One" HealthBar="AntennaBars_42" CommandSet="Cmd" Side="Allies" ButtonImage="Icon">
                <Body><ActiveBody id="BodyTag"/></Body>
            </GameObject>
            <GameObject id="Two" Side="Allies" ButtonImage="Icon" CommandSet="Cmd" HealthBar="AntennaBars_42">
                <Body><ActiveBody id="BodyTag"/></Body>
            </GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let mut chunks = &stream.files.bin[4..];
    for asset in &manifest.assets {
        let (payload, rest) = chunks.split_at(asset.chunk_sizes.instance as usize);
        chunks = rest;
        let expected = match asset.name {
            b"GameObject:Base" | b"GameObject:Inherited" => 0x3e05_6709_u32,
            b"GameObject:Override" => 0xceaf_7280,
            b"GameObject:Blank" => 0,
            b"GameObject:One" => {
                assert_eq!(asset.instance_hash, 0xa188_e491);
                0x3e05_6709
            }
            b"GameObject:Two" => {
                assert_eq!(asset.instance_hash, 0x008d_9607);
                0x3e05_6709
            }
            b"HealthBarTemplate:AntennaBars_42" => continue,
            _ => panic!("unexpected asset {:?}", asset.name),
        };
        assert_eq!(&payload[0x910..0x914], &expected.to_le_bytes());
        assert_eq!(asset.references.iter().len(), 0);
        assert_eq!(asset.chunk_sizes.imports, 0);
    }
    assert_eq!(manifest.assets.len(), 7);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compiles_credits_with_ansi_strings_and_empty_lines() {
    let root = scratch_root();
    let xml = root.join("credits.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Credits id="Example">
                <Scroll Rate="1" RateEveryFrame="2" ScrollDown="true"/>
                <Style Name="TitleFont">
                    <Color R="1" G="2" B="3"/>
                    <Font Name="É" Size="12"/>
                </Style>
                <CreditItem Style="TitleFont">
                    <Text>É—</Text>
                    <Text>        </Text>
                </CreditItem>
            </Credits>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let compile = |encoding: &str| {
        let output = root.join(encoding);
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .env("BAB_EA_XML_ENCODING", encoding)
            .arg("compile-static")
            .arg(&xml)
            .arg("--data-root")
            .arg(&root)
            .arg("--references")
            .arg(&root)
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        output
    };
    let output = compile("windows-1252");
    let manifest_bytes = fs::read(output.join("credits.manifest")).unwrap();
    let manifest = Manifest::parse(&manifest_bytes).unwrap();
    let [asset] = manifest.assets.as_slice() else {
        panic!("expected one Credits asset");
    };
    assert_eq!(asset.type_hash, 0x10d6_57ee);
    assert_eq!(asset.chunk_sizes.instance, 96);
    let binary = fs::read(output.join("credits.bin")).unwrap();
    let payload = &binary[4..];
    assert_eq!(
        &payload[..32],
        [0_u32, 1, 2, 1, 1, 32, 1, 60]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    assert_eq!(&payload[56..60], b"\xc9\0\0\0");
    assert_eq!(
        &payload[72..88],
        [2_u32, 88, 0, 92].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(&payload[88..], b"\xc9\x97\0\0\0\0\0\0");
    assert_eq!(
        &fs::read(output.join("credits.relo")).unwrap()[4..],
        [20_u32, 28, 44, 68, 76, 84, u32::MAX]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    let utf8 = fs::read(compile("utf-8").join("credits.bin")).unwrap();
    let utf8 = &utf8[4..];
    assert_eq!(&utf8[56..60], "É\0\0".as_bytes());
    assert_eq!(
        &utf8[72..88],
        [5_u32, 88, 0, 96].map(u32::to_le_bytes).as_flattened()
    );
    assert_eq!(&utf8[88..], "É—\0\0\0\0\0\0\0".as_bytes());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn xml_hash_matches_ea_at_exact_block_boundaries() {
    let root = scratch_root();
    let xml = root.join("xml-hash-block-boundary.xml");
    const DECLARATION: &str = r#"<?xml version="1.0" encoding="Windows-1252"?>"#;
    const NAMESPACE: &str = r#" xmlns="uri:ea.com:eala:asset""#;
    for (length, expected) in [
        (511, 0x6f22_a507),
        (512, 0x8fbb_6ad4),
        (513, 0xca65_304a),
        (1024, 0x4bd9_3af3),
        (2048, 0xa4d9_dd5f),
        (4096, 0x916f_b2ad),
    ] {
        let prefix = format!(r#"<EvaEvent id="Probe{length}"><!--"#);
        let suffix = "--></EvaEvent>";
        let padding =
            "p".repeat(length - DECLARATION.len() - NAMESPACE.len() - prefix.len() - suffix.len());
        fs::write(
            &xml,
            format!("<AssetDeclaration{NAMESPACE}>{prefix}{padding}{suffix}</AssetDeclaration>"),
        )
        .unwrap();
        let output = compile_static(&xml, &root, &root).unwrap();
        let manifest = Manifest::parse(&output.manifest).unwrap();
        assert_eq!(manifest.assets[0].instance_hash, expected, "{length} bytes");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn multiline_xml_comments_match_ea_instance_hashes() {
    let root = scratch_root();
    let xml = root.join("multiline-comment.xml");
    for comment in [
        "first\nsecond\nthird\nlast",
        "first\r\nsecond\r\nthird\r\nlast",
        "first\nsecond\rthird\r\nlast",
    ] {
        fs::write(
            &xml,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><EvaEvent id="MultilineComment"><!--{comment}--></EvaEvent></AssetDeclaration>"#
            ),
        )
        .unwrap();
        let output = compile_static(&xml, &root, &root).unwrap();
        let manifest = Manifest::parse(&output.manifest).unwrap();
        assert_eq!(manifest.assets[0].instance_hash, 0x7072_4373);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn utf8_xml_hashes_match_ea() {
    let root = scratch_root();
    let xml = root.join("xml-encoding.xml");
    let output = root.join("output");
    let declarations = [
        ("PlayerTech_Allied", 0x8972_88bf),
        ("PlayerTech_Generic_Rank_1", 0xf6dd_afa6),
        ("PlayerTech_Japan", 0x22fe_367b),
        ("PlayerTech_Soviet", 0x14fa_2774),
    ];
    let mut content = String::from(r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">"#);
    for (name, _) in declarations {
        content.push_str(&format!(r#"<PlayerTech id="{name}"/>"#));
    }
    content.push_str(&format!(
        r#"<PlayerTech id="Accent"><!--café {} İ 😀 {}--></PlayerTech></AssetDeclaration>"#,
        "X".repeat(450),
        "Y".repeat(570)
    ));
    fs::write(&xml, content).unwrap();
    let built_exe = Path::new(env!("CARGO_BIN_EXE_binary-asset-builder"));
    let launcher = root.join("launcher");
    fs::create_dir(&launcher).unwrap();
    let exe = launcher.join(built_exe.file_name().unwrap());
    fs::copy(built_exe, &exe).unwrap();
    fs::write(launcher.join("binary-asset-builder.encoding"), "utf-8\r\n").unwrap();
    let result = std::process::Command::new(exe)
        .env_remove("BAB_EA_XML_ENCODING")
        .arg("compile-static")
        .arg(&xml)
        .arg("--data-root")
        .arg(&root)
        .arg("--references")
        .arg(&root)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(output.join("xml-encoding.manifest")).unwrap();
    let manifest = Manifest::parse(&bytes).unwrap();
    assert_eq!(manifest.assets.len(), 5);
    for (name, expected) in declarations.into_iter().chain([("Accent", 0xaf26_01f9)]) {
        let asset_name = format!("PlayerTech:{name}");
        let entry = manifest
            .assets
            .iter()
            .find(|entry| entry.name == asset_name.as_bytes())
            .unwrap();
        assert_eq!(entry.instance_hash, expected, "{asset_name}");
    }
    fs::remove_file(xml).unwrap();
    fs::remove_dir_all(output).unwrap();
    // Leave the executed copy in Cargo's scratch space for Cargo to clean.
}

#[test]
fn music_track_inheritance_matches_ea_stream() {
    let root = scratch_root();
    let xml = root.join("music-track-inheritance.xml");
    let schema_dir = root.join("Schemas/xsd");
    fs::create_dir_all(&schema_dir).unwrap();
    fs::write(
        schema_dir.join("CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="MusicTrack"><xs:sequence>
            <xs:element name="VolumeSliderMultiplier" type="xs:string" maxOccurs="unbounded"/>
          </xs:sequence></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    fs::write(
        &xml,
        include_bytes!("fixtures/music-track-inheritance/music-track-inheritance.xml"),
    )
    .unwrap();

    let stream = compile_static(&xml, &root, &root).unwrap();
    assert_eq!(
        stream.manifest,
        include_bytes!("fixtures/music-track-inheritance/music-track-inheritance.manifest"),
    );
    assert_eq!(
        stream.files.bin,
        include_bytes!("fixtures/music-track-inheritance/music-track-inheritance.bin"),
    );
    assert_eq!(
        stream.files.relo,
        include_bytes!("fixtures/music-track-inheritance/music-track-inheritance.relo"),
    );
    assert_eq!(
        stream.files.imp,
        include_bytes!("fixtures/music-track-inheritance/music-track-inheritance.imp"),
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn audio_event_overridable_inherits_and_matches_uprising_map_payload() {
    let root = scratch_root();
    let xml = root.join("map.xml");
    fs::create_dir_all(root.join("Schemas/xsd")).unwrap();
    fs::write(
        root.join("Schemas/xsd/CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="AudioEvent"><xs:sequence>
            <xs:element name="PitchShift" type="xs:string"/>
            <xs:element name="InitialDelay" type="xs:string"/>
            <xs:element name="Sound" type="xs:string" maxOccurs="unbounded"/>
          </xs:sequence></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    fs::write(
        root.join("BaseSoundEffect.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
          <AudioEvent id="BaseSoundEffect" ShrunkenPitchModifier="2" ShrunkenVolumeModifier="85"
              MinRange="300" MaxRange="1000" ReverbEffectLevel="100"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
          <Includes>
            <Include type="reference" source="DATA:audio.xml"/>
            <Include type="instance" source="DATA:BaseSoundEffect.xml"/>
          </Includes>
          <AudioEventOverridable id="A02_SuperNanoShield_Loop"
              inheritFrom="AudioEventOverridable:BaseSoundEffectOverridable"
              Volume="100" Limit="2" Control="LOOP SEQUENTIAL"
              Type="WORLD SHROUDED EVERYONE" SubmixSlider="SOUNDFX">
            <PitchShift Low="-2" High="2"/>
            <InitialDelay Low="0" High="200"/>
            <Sound>A02_SuperNanoShieldLPa</Sound>
            <Sound>A02_SuperNanoShieldLPb</Sound>
            <Sound>A02_SuperNanoShieldLPc</Sound>
          </AudioEventOverridable>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let files = [
        (0xc9d1_7508, b"AudioFile:A02_SuperNanoShieldLPa"),
        (0x0448_1f9c, b"AudioFile:A02_SuperNanoShieldLPb"),
        (0x4150_8dd8, b"AudioFile:A02_SuperNanoShieldLPc"),
    ];
    let ids = files.map(|(instance_id, _)| AssetId {
        type_id: 0x166b_084d,
        instance_id,
    });
    let sizes = ChunkSizes {
        instance: 0,
        relocations: 0,
        imports: 0,
    };
    let mut references = Manifest {
        version: 6,
        byte_order: ByteOrder::Little,
        is_linked: true,
        stream_checksum: 0,
        all_types_hash: 0x54ee_e764,
        total_instance_data_size: 0,
        max_chunk_sizes: sizes,
        assets: Vec::new(),
        referenced_manifests: Vec::new(),
    };
    fs::write(
        root.join("worldbuilder.manifest"),
        references.encode().unwrap(),
    )
    .unwrap();
    references.assets = ids
        .into_iter()
        .zip(files)
        .map(|(id, (_, name))| AssetEntry {
            id,
            type_hash: 0,
            instance_hash: 0,
            chunk_sizes: sizes,
            name,
            source_file_name: b"DATA:audio.xml",
            references: AssetReferences::from_ids(&[]),
            tokenized: Some(0),
        })
        .collect();
    fs::write(root.join("audio.manifest"), references.encode().unwrap()).unwrap();
    fs::write(
        root.join("audio.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"/>"#,
    )
    .unwrap();
    let stream = compile_map(&xml, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [asset] = manifest.assets.as_slice() else {
        panic!("expected only the map-local audio override");
    };
    assert_eq!(
        asset.name,
        b"AudioEventOverridable:A02_SuperNanoShield_Loop"
    );
    assert_eq!(asset.id.type_id, 0x1084_5383);
    assert_eq!(asset.type_hash, 0x8a26_7f59);
    assert_eq!(asset.references.iter().collect::<Vec<_>>(), ids);
    // Osaka's shipped Uprising map stream, without the stream header.
    assert_eq!(
        &stream.files.bin[4..],
        [
            0_u32,
            0x3f80_0000,
            0,
            0,
            0,
            0x4000_0000,
            0x3f59_9999,
            0x3f80_0000,
            2,
            2,
            0x86,
            3,
            0x4396_0000,
            0x447a_0000,
            0,
            0x3f00_0000,
            0x3f80_0000,
            0x3e4c_cccc,
            0x3f80_0000,
            0x3f80_0000,
            0xbc,
            0xc0,
            0,
            0,
            0xc8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            3,
            0x98,
            0,
            0,
            1,
            1000,
            0x3f80_0000,
            2,
            1000,
            0x3f80_0000,
            3,
            1000,
            0x3f80_0000,
            0,
            0xc000_0000,
            0x4000_0000,
            0,
            200,
        ]
        .map(u32::to_le_bytes)
        .as_flattened()
    );
    assert_eq!(
        &stream.files.relo[4..],
        [0x8c_u32, 0x50, 0x54, 0x60, u32::MAX]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    assert_eq!(
        &stream.files.imp[4..],
        [0x98_u32, 0xa4, 0xb0, u32::MAX]
            .map(u32::to_le_bytes)
            .as_flattened()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn emits_the_concrete_external_audio_type_and_local_movie_import() {
    let root = scratch_root();
    let xml = root.join("sample.xml");
    let reference = root.join("baseline.xml");
    let manifest_path = root.join("baseline.manifest");
    fs::write(
        &reference,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" />"#,
    )
    .unwrap();
    fs::write(&xml, r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="reference" source="DATA:baseline.xml" /></Includes>
        <VideoEventList id="ui_archemaiden"><EventList><Movie MovieAsset="ui_archemaiden" /></EventList></VideoEventList>
        <UnitIntro id="Japan_ArcherMaiden_UnitIntro" Video="ui_archemaiden" Audio="MIIn_ArcherMaiden" />
        <Video id="ui_archemaiden" Filename="ui_archemaiden" Volume="105" />
    </AssetDeclaration>"#).unwrap();

    let missing_reference = compile_static(&xml, &root, &root).err().unwrap();
    assert_eq!(missing_reference.kind(), std::io::ErrorKind::NotFound);

    let sizes = ChunkSizes {
        instance: 0,
        relocations: 0,
        imports: 0,
    };
    let base = Manifest {
        version: 6,
        byte_order: ByteOrder::Little,
        is_linked: true,
        stream_checksum: 0,
        all_types_hash: 0x54ee_e764,
        total_instance_data_size: 0,
        max_chunk_sizes: sizes,
        assets: vec![AssetEntry {
            id: AssetId {
                type_id: 0x844d_7b9f,
                instance_id: 0xface_2fcc,
            },
            type_hash: 0,
            instance_hash: 0,
            chunk_sizes: sizes,
            name: b"AudioEvent:MIIn_ArcherMaiden",
            source_file_name: b"DATA:baseline.xml",
            references: AssetReferences::from_ids(&[]),
            tokenized: Some(0),
        }],
        referenced_manifests: Vec::new(),
    };
    fs::write(&manifest_path, base.encode().unwrap()).unwrap();
    let result = compile_static(&xml, &root, &root);
    for path in [xml, reference, manifest_path] {
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.referenced_manifests[0].path, b"baseline.manifest");
    let [video, intro, events] = manifest.assets.as_slice() else {
        panic!("expected three compiled static assets");
    };
    assert_eq!(intro.instance_hash, 0x4be3_7748);
    assert_eq!(
        intro.references.iter().next(),
        Some(AssetId {
            type_id: 0x844d_7b9f,
            instance_id: 0xface_2fcc,
        })
    );
    assert_eq!(events.instance_hash, 0x279d_e4c1);
    assert_eq!(events.references.iter().next(), Some(video.id));
    assert_eq!(
        &stream.files.imp[4..],
        &[
            8, 0, 0, 0, 255, 255, 255, 255, 28, 0, 0, 0, 255, 255, 255, 255
        ]
    );
}
#[test]
fn compiles_ai_budget_with_the_sdk_relocation_order() {
    let root = scratch_root();
    let xml = root.join("budget.xml");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <AIBudgetStateDefinition id="NewProductionDefenseBudget">
                <Heuristic><ConstantHeuristic/></Heuristic>
                <Budget>
                    <AccountShare Account="PRODUCTION" Percent="90%"/>
                    <AccountShare Account="DEFENSE" Percent="10%"/>
                </Budget>
            </AIBudgetStateDefinition>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let result = compile_static(&xml, &root, &root);
    fs::remove_file(xml).unwrap();
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let asset = &manifest.assets[0];
    assert_eq!(asset.type_hash, 0x99ff_1736);
    assert_eq!(asset.instance_hash, 0x2c94_a214);
    assert_eq!(asset.chunk_sizes.instance, 48);
    let expected: Vec<_> = [16, 8, 36, u32::MAX]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!(&stream.files.relo[4..], expected);
}

#[test]
fn compiles_inherited_ai_personality_from_an_instance_include() {
    let root = scratch_root();
    let bases = root.join("bases.xml");
    let xml = root.join("ai.xml");
    fs::write(
        &bases,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <AIPersonalityDefinition id="Base" PersonalityType="Base" DesiredExcessPowerBuffer="100">
                <SpecificUnitCap Unit="ExampleUnit" Cap="3"/>
                <CountAsStructureForBuildPurposesFilter Rule="ANY" Include="STRUCTURE">
                    <ExcludeThing>ExampleUnit</ExcludeThing>
                </CountAsStructureForBuildPurposesFilter>
            </AIPersonalityDefinition>
            <AIPersonalityDefinition id="Intermediate" PersonalityType="Intermediate" inheritFrom="Base">
                <UnitCap Cap="20" Difficulty="MEDIUM"/>
            </AIPersonalityDefinition>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="instance" source="bases.xml"/></Includes>
            <AIPersonalityDefinition id="Child" PersonalityType="Child" inheritFrom="Intermediate"
                SkirmishPersonality="true" DesiredExcessPowerBuffer="50">
                <UnitCap Cap="40" Difficulty="HARD"/>
            </AIPersonalityDefinition>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let result = compile_static(&xml, &root, &root);
    fs::remove_file(xml).unwrap();
    fs::remove_file(bases).unwrap();
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let [asset] = manifest.assets.as_slice() else {
        panic!("expected only the child AI personality");
    };
    assert_eq!(asset.name, b"AIPersonalityDefinition:Child");
    assert_eq!(asset.references.iter().len(), 0);
    let payload = &stream.files.bin[4..];
    let word = |offset| u32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap());
    assert_eq!(word(24), 50);
    assert_eq!(payload[508], 1);
    assert_eq!(word(252), 2);
    let caps = word(256) as usize;
    assert_eq!([word(caps), word(caps + 4)], [20, 2]);
    assert_eq!([word(caps + 8), word(caps + 12)], [40, 4]);
    assert_eq!(word(364), 1);
    let specific_cap = word(368) as usize;
    assert_eq!(word(specific_cap + 4), 3);
    assert_eq!(word(388), 2);
    assert_eq!(word(488), 1);
    assert_eq!(word(word(492) as usize), word(specific_cap));
    let expected: Vec<_> = [8, 256, 368, 492, u32::MAX]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!(&stream.files.relo[4..], expected);
}

#[test]
fn compiles_w3d_collision_box_with_the_sdk_layout() {
    let root = scratch_root();
    let xml = root.join("box.w3x");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DCollisionBox id="AUGUNSHIP_COL.OBBOX01">
                <Center X="7.289608" Y="-0.024450" Z="5.834013"/>
                <Extent X="22.339098" Y="6.380490" Z="5.834013"/>
            </W3DCollisionBox>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let result = compile_static(&xml, &root, &root);
    fs::remove_file(xml).unwrap();
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let asset = &manifest.assets[0];
    assert_eq!(asset.id.type_id, 0xe318_1c04);
    assert_eq!(asset.type_hash, 0x6e26_f699);
    assert_eq!(asset.chunk_sizes.instance, 32);
    let vectors = [
        7.289_608_f32,
        -0.024_450,
        5.834_013,
        22.339_098,
        6.380_49,
        5.834_013,
    ];
    let expected: Vec<_> = [0; 4]
        .into_iter()
        .chain(vectors.into_iter().flat_map(f32::to_le_bytes))
        .chain([0; 4])
        .collect();
    assert_eq!(&stream.files.bin[4..], expected);
    assert_eq!(stream.files.relo.len(), 4);
    assert_eq!(stream.files.imp.len(), 4);
}

#[test]
fn compiles_w3d_hierarchy_with_hashed_pivot_names() {
    let root = scratch_root();
    let xml = root.join("hierarchy.w3x");
    fs::write(
        &xml,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <W3DHierarchy id="Example">
                <Pivot Name="ROOTTRANSFORM" Parent="-1">
                    <Translation X="2" Y="3" Z="4"/>
                    <Rotation X="0" Y="0" Z="0" W="1"/>
                    <FixupMatrix M00="1" M11="1" M22="1" M30="5"/>
                </Pivot>
            </W3DHierarchy>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let result = compile_static(&xml, &root, &root);
    fs::remove_file(xml).unwrap();
    fs::remove_dir(root).unwrap();

    let stream = result.unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets[0].type_hash, 0xed94_de61);
    assert_eq!(manifest.assets[0].chunk_sizes.instance, 112);
    let words: Vec<_> = stream.files.bin[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect();
    assert_eq!(&words[..5], &[0, 1, 12, 0xcef3_087b, u32::MAX]);
    assert_eq!(
        &words[5..8],
        &[2_f32.to_bits(), 3_f32.to_bits(), 4_f32.to_bits()]
    );
    assert_eq!(words[11], 1_f32.to_bits());
    assert_eq!(words[15], 5_f32.to_bits());
    assert_eq!(&stream.files.relo[4..], &[8, 0, 0, 0, 255, 255, 255, 255]);
    assert_eq!(stream.files.imp.len(), 4);
}

#[test]
fn game_object_duplicate_precedence_matches_ea() {
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(schemas.join("CnC3Types.xsd"), r#"
        <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:complexType name="GameObject"><xs:sequence><xs:element name="Body" type="Body"/></xs:sequence></xs:complexType>
            <xs:complexType name="Body"><xs:sequence><xs:element name="ImmortalBody" type="ImmortalBody"/></xs:sequence></xs:complexType>
            <xs:complexType name="ImmortalBody"/>
        </xs:schema>
    "#).unwrap();
    let declaration = |body: &str| {
        format!("<AssetDeclaration xmlns=\"uri:ea.com:eala:asset\">{body}</AssetDeclaration>")
    };
    let game_object = |energy| {
        format!(
            "<GameObject id=\"SameObject\" EnergyProduction=\"{energy}\"><Body><ImmortalBody id=\"Body\" MaxHealth=\"1\"/></Body></GameObject>"
        )
    };
    fs::write(root.join("base.xml"), declaration(&game_object(11))).unwrap();
    fs::write(
        root.join("overlay.xml"),
        declaration(
            r#"
        <Includes><Include type="instance" source="base.xml"/></Includes>
        <GameObject id="SameObject" inheritFrom="SameObject" EnergyProduction="22"/>
    "#,
        ),
    )
    .unwrap();
    fs::write(
        root.join("wrapper.xml"),
        declaration(r#"<Includes><Include type="all" source="base.xml"/></Includes>"#),
    )
    .unwrap();
    let input = root.join("root.xml");
    for (first, second, source, energy, local) in [
        ("base.xml", "overlay.xml", "DATA:base.xml", 11, false),
        ("wrapper.xml", "overlay.xml", "DATA:base.xml", 11, false),
        ("overlay.xml", "base.xml", "DATA:overlay.xml", 22, false),
        ("base.xml", "overlay.xml", "DATA:root.xml", 44, true),
    ] {
        let local = if local {
            game_object(44)
        } else {
            String::new()
        };
        fs::write(&input, declaration(&format!(
            r#"<Includes><Include type="all" source="{first}"/><Include type="all" source="{second}"/></Includes>{local}"#,
        ))).unwrap();
        let stream = compile_static(&input, &root, &root).unwrap();
        let manifest = Manifest::parse(&stream.manifest).unwrap();
        assert_eq!(manifest.assets.len(), 1);
        assert_eq!(manifest.assets[0].source_file_name, source.as_bytes());
        let bytes = &stream.files.bin[4..];
        let object = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        assert_eq!(
            i32::from_le_bytes(bytes[object + 0x88..object + 0x8c].try_into().unwrap()),
            energy
        );
    }
    fs::write(
        &input,
        declaration(&format!("{}{}", game_object(11), game_object(66))),
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("duplicate asset ID GameObject:SameObject")
    );
}

#[test]
fn audio_file_duplicate_definitions_retain_distinct_sidecars() {
    let root = scratch_root();
    let source = include_bytes!("fixtures/audio-pcm/audio-file-probe.wav");
    fs::write(root.join("MiXeD.wav"), source).unwrap();
    let declaration = |body: &str| {
        format!(r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">{body}</AssetDeclaration>"#)
    };
    let default = r#"<AudioFile id="Voice" File="MiXeD.wav"/>"#;
    fs::write(root.join("first.xml"), declaration(default)).unwrap();
    fs::write(root.join("same.xml"), declaration(default)).unwrap();
    fs::write(
        root.join("second.xml"),
        declaration(
            r#"<AudioFile id="Voice" File="MiXeD.wav" SubtitleStringName="DIALOGEVENT:KeepCase"/>"#,
        ),
    )
    .unwrap();
    let entry = root.join("mod.xml");
    fs::write(
        &entry,
        declaration(
            r#"<Includes>
                <Include type="all" source="first.xml"/>
                <Include type="all" source="same.xml"/>
                <Include type="all" source="second.xml"/>
            </Includes>"#,
        ),
    )
    .unwrap();

    let stream = compile_static(&entry, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(manifest.assets[0].source_file_name, b"DATA:first.xml");
    assert_eq!(stream.custom_data.len(), 2);
    assert_ne!(stream.custom_data[0].0, stream.custom_data[1].0);
    assert!(
        stream
            .files
            .bin
            .windows(b"DIALOGEVENT:mixedSubTitle\0".len())
            .any(|bytes| bytes == b"DIALOGEVENT:mixedSubTitle\0")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_asset_duplicate_precedence_matches_ea() {
    let root = scratch_root();
    let declaration = |body: &str| {
        format!(r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">{body}</AssetDeclaration>"#)
    };
    fs::write(
        root.join("first.xml"),
        declaration(
            r#"
        <PlayerTech id="SiblingPriority" TechPointsRequired="11"/>
        <PlayerTech id="ParentPriority" TechPointsRequired="12"/>
    "#,
        ),
    )
    .unwrap();
    fs::write(
        root.join("second.xml"),
        declaration(
            r#"
        <PlayerTech id="SiblingPriority" TechPointsRequired="21"/>
        <PlayerTech id="ParentPriority" TechPointsRequired="22"/>
    "#,
        ),
    )
    .unwrap();
    let input = root.join("precedence.xml");
    let body = r#"
        <Includes><Include type="all" source="first.xml"/><Include type="all" source="second.xml"/></Includes>
        <PlayerTech id="ParentPriority" TechPointsRequired="30"/>
    "#;
    fs::write(&input, declaration(body)).unwrap();

    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 2);
    let mut offset = 4;
    for asset in &manifest.assets {
        let (tech_points, source) = match asset.name {
            b"PlayerTech:SiblingPriority" => (11, "DATA:first.xml"),
            b"PlayerTech:ParentPriority" => (30, "DATA:precedence.xml"),
            name => panic!("unexpected asset {}", String::from_utf8_lossy(name)),
        };
        assert_eq!(asset.source_file_name, source.as_bytes());
        assert_eq!(
            stream.files.bin[offset + 4..offset + 8],
            [tech_points, 0, 0, 0]
        );
        offset += asset.chunk_sizes.instance as usize;
    }

    fs::write(
        &input,
        declaration(&format!(
            r#"{body}<PlayerTech id="ParentPriority" TechPointsRequired="40"/>"#
        )),
    )
    .unwrap();
    let error = compile_static(&input, &root, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("duplicate asset ID PlayerTech:ParentPriority")
    );
}

fn copy_bundled_sdk_schema(repo: &Path, root: &Path) {
    let mut schema_dirs = vec![(repo.join("schemas/ra3/xsd"), root.join("Schemas/xsd"))];
    while let Some((source, destination)) = schema_dirs.pop() {
        fs::create_dir_all(&destination).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let target = destination.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                schema_dirs.push((entry.path(), target));
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
}

#[test]
fn sdk_static_image_rotation_matches_ea() {
    let root = scratch_root();
    let data = root.join("Mods/ImageRotation/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("mod.xml");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let fixture = fixtures.join("image-rotation");
    let xml = fs::read_to_string(fixture.join("mod.xml")).unwrap();
    fs::write(&input, &xml).unwrap();
    fs::copy(
        fixtures.join("on-demand-texture/probe-dxt.dds"),
        data.join("probe-dxt.dds"),
    )
    .unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/imagerotation/data");
    for file in ["mod.manifest", "mod.bin", "mod.imp", "mod.relo"] {
        assert_eq!(
            fs::read(output.join(file)).unwrap(),
            fs::read(fixture.join(file)).unwrap(),
            "{file}"
        );
    }
    let invalid = xml.replace("Rotated=\"False\"", "Rotated=\"FALSE\"");
    fs::write(&input, invalid).unwrap();
    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert!(error.to_string().contains("invalid Rotated"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_object_filters_match_ea() {
    let root = scratch_root();
    let built = root.join("builtmods");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = repo.join("tests/fixtures");
    copy_bundled_sdk_schema(repo, &root);
    for (name, mod_name) in [
        ("logic-command-status-filter", "statusprobe"),
        ("object-filter-variants", "statusexpanded"),
    ] {
        let data = root.join("Mods").join(mod_name).join("Data");
        fs::create_dir_all(&data).unwrap();
        let input = data.join("mod.xml");
        let output = built.join("mods").join(mod_name).join("data");
        let fixture = fixtures.join(name);
        fs::copy(fixture.join("mod.xml"), &input).unwrap();
        compile_sdk_static(&input, &root, &built).unwrap();
        for file in ["mod.manifest", "mod.bin", "mod.imp", "mod.relo"] {
            assert_eq!(
                fs::read(output.join(file)).unwrap(),
                fs::read(fixture.join(file)).unwrap(),
                "{name}/{file}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_player_tech_binding_inheritance_matches_ea() {
    let root = scratch_root();
    let built = root.join("builtmods");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_bundled_sdk_schema(repo, &root);
    let fixtures = repo.join("tests/fixtures/player-tech-binding-inheritance");
    for mode in ["local", "instance"] {
        let mod_name = format!("techbindings-{mode}");
        let data = root.join("Mods").join(&mod_name).join("Data");
        fs::create_dir_all(&data).unwrap();
        let fixture = fixtures.join(mode);
        let input = data.join("mod.xml");
        fs::copy(fixture.join("mod.xml"), &input).unwrap();
        if mode == "instance" {
            fs::copy(fixture.join("base.xml"), data.join("base.xml")).unwrap();
        }
        compile_sdk_static(&input, &root, &built).unwrap();
        let output = built.join("mods").join(mod_name).join("data");
        for file in ["mod.manifest", "mod.bin", "mod.imp", "mod.relo"] {
            assert!(
                fs::read(output.join(file)).unwrap() == fs::read(fixture.join(file)).unwrap(),
                "{mode}/{file} differs from EA"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_misc_eva_accepts_empty_references() {
    let root = scratch_root();
    let data = root.join("Mods/Empty/Data");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    let input = data.join("mod.xml");
    let fixture = include_str!("fixtures/misc-eva-empty-reference/mod.xml");
    fs::write(&input, fixture).unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/empty/data");
    for (file, expected) in [
        (
            "mod.manifest",
            include_bytes!("fixtures/misc-eva-empty-reference/mod.manifest").as_slice(),
        ),
        (
            "mod.bin",
            include_bytes!("fixtures/misc-eva-empty-reference/mod.bin").as_slice(),
        ),
        (
            "mod.imp",
            include_bytes!("fixtures/misc-eva-empty-reference/mod.imp").as_slice(),
        ),
        (
            "mod.relo",
            include_bytes!("fixtures/misc-eva-empty-reference/mod.relo").as_slice(),
        ),
    ] {
        assert_eq!(fs::read(output.join(file)).unwrap(), expected, "{file}");
    }

    for replacement in ["", r#" IncomingRadarTransmission="   ""#] {
        let invalid = fixture.replace(r#" IncomingRadarTransmission="""#, replacement);
        assert_ne!(fixture, invalid);
        fs::write(&input, invalid).unwrap();
        let error = compile_sdk_static(&input, &root, &built).unwrap_err();
        assert!(error.to_string().contains("IncomingRadarTransmission"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sdk_static_damage_fx_inheritance_matches_ea_stream() {
    let root = scratch_root();
    let data = root.join("Mods/Test/Data");
    let schemas = root.join("Schemas/xsd");
    let built = root.join("builtmods");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        include_str!("../schemas/ra3/xsd/AssetTypeDamageFX.xsd").replace(
            "</xs:schema>",
            r#"<xs:complexType name="BaseAssetType"/></xs:schema>"#,
        ),
    )
    .unwrap();
    let input = data.join("mod.xml");
    fs::write(
        &input,
        include_bytes!("fixtures/damage-fx-inheritance/mod.xml"),
    )
    .unwrap();
    compile_sdk_static(&input, &root, &built).unwrap();
    let output = built.join("mods/test/data");
    for (file, expected) in [
        (
            "mod.manifest",
            include_bytes!("fixtures/damage-fx-inheritance/mod.manifest").as_slice(),
        ),
        (
            "mod.bin",
            include_bytes!("fixtures/damage-fx-inheritance/mod.bin").as_slice(),
        ),
        (
            "mod.imp",
            include_bytes!("fixtures/damage-fx-inheritance/mod.imp").as_slice(),
        ),
        (
            "mod.relo",
            include_bytes!("fixtures/damage-fx-inheritance/mod.relo").as_slice(),
        ),
    ] {
        assert_eq!(fs::read(output.join(file)).unwrap(), expected, "{file}");
    }

    fs::write(
        data.join("base.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><DamageFX id="GenericStructureDamageFX"/></AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="instance" source="base.xml"/></Includes>
            <DamageFX id="VehicleDamageFX" inheritFrom="GenericStructureDamageFX"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let error = compile_sdk_static(&input, &root, &built).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("DamageFX base GenericStructureDamageFX is not a BaseInheritableAsset")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn armor_inheritance_preserves_base_entries_and_overrides_scalars() {
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        include_str!("../schemas/ra3/xsd/AssetTypeArmorTemplate.xsd").replace(
            "</xs:schema>",
            r#"<xs:complexType name="BaseInheritableAsset"/></xs:schema>"#,
        ),
    )
    .unwrap();
    let compile = |declarations| {
        let input = root.join("armor.xml");
        fs::write(
            &input,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">{declarations}</AssetDeclaration>"#
            ),
        )
        .unwrap();
        compile_static(&input, &root, &root).unwrap()
    };
    let inherited = compile(
        r#"<ArmorTemplate id="BaseArmor" Default="50%" DamageScalar="20%">
              <Armor Damage="GUN" Percent="25%"/>
           </ArmorTemplate>
           <ArmorTemplate id="ChildArmor" inheritFrom="BaseArmor" DamageScalar="80%">
              <Armor Damage="GUN" Percent="90%"/>
           </ArmorTemplate>"#,
    );
    let explicit = compile(
        r#"<ArmorTemplate id="ChildArmor" Default="50%" DamageScalar="80%">
              <Armor Damage="GUN" Percent="25%"/>
              <Armor Damage="GUN" Percent="90%"/>
           </ArmorTemplate>"#,
    );
    let manifest = Manifest::parse(&inherited.manifest).unwrap();
    assert_eq!(manifest.assets[0].name, b"ArmorTemplate:BaseArmor");
    assert_eq!(manifest.assets[1].name, b"ArmorTemplate:ChildArmor");
    let base = manifest.assets[0].chunk_sizes;
    assert_eq!(
        inherited.files.bin[4 + base.instance as usize..],
        explicit.files.bin[4..]
    );
    assert_eq!(
        inherited.files.relo[4 + base.relocations as usize..],
        explicit.files.relo[4..]
    );
}

#[test]
fn forward_inheritance_reapplies_the_parent_at_its_declaration() {
    let root = scratch_root();
    copy_bundled_sdk_schema(Path::new(env!("CARGO_MANIFEST_DIR")), &root);
    let input = root.join("forward.xml");
    fs::write(
        &input,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <WeaponTemplate id="Base"><ScatterRadiusVsType Radius="17"><Filter Rule="ANY"/></ScatterRadiusVsType></WeaponTemplate>
        <WeaponTemplate id="Early" inheritFrom="Middle" ClipSize="3"/>
        <WeaponTemplate id="Middle" inheritFrom="Base" ClipSize="5"/>
        <WeaponTemplate id="Late" inheritFrom="Middle" ClipSize="7"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    for (name, size) in [
        ("Base", 2016),
        ("Early", 2016),
        ("Middle", 2408),
        ("Late", 2408),
    ] {
        let name = format!("WeaponTemplate:{name}");
        let asset = manifest
            .assets
            .iter()
            .find(|asset| asset.name == name.as_bytes())
            .unwrap();
        assert_eq!(asset.chunk_sizes.instance, size, "{name}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inherited_upgrade_payload_matches_ea() {
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        include_str!("../schemas/ra3/xsd/AssetTypeUpgradeTemplate.xsd").replace(
            "</xs:schema>",
            r#"<xs:complexType name="BaseInheritableAsset"/></xs:schema>"#,
        ),
    )
    .unwrap();
    let input = root.join("upgrade.xml");
    fs::write(
        &input,
        include_bytes!("fixtures/inherited-upgrade/upgrade.xml"),
    )
    .unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 2);
    let mut payload = &stream.files.bin[4..];
    let mut relocations = &stream.files.relo[4..];
    for asset in &manifest.assets {
        let ea: &[u8] = match asset.name {
            b"UpgradeTemplate:UpgradeProbeBase" => {
                include_bytes!("fixtures/inherited-upgrade/base.asset")
            }
            b"UpgradeTemplate:UpgradeProbeChild" => {
                include_bytes!("fixtures/inherited-upgrade/child.asset")
            }
            _ => panic!("unexpected upgrade {:?}", asset.name),
        };
        let (actual_payload, rest) = payload.split_at(asset.chunk_sizes.instance as usize);
        payload = rest;
        let (actual_relocations, rest) =
            relocations.split_at(asset.chunk_sizes.relocations as usize);
        relocations = rest;
        assert_eq!(actual_payload, &ea[32..32 + actual_payload.len()]);
        assert_eq!(actual_relocations, &ea[32 + actual_payload.len()..]);
        assert_eq!(asset.instance_hash.to_le_bytes(), ea[12..16]);
    }
}

#[test]
fn inherited_fx_lists_match_ea() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inherited-fx");
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    let schema = include_str!("../schemas/ra3/xsd/AssetTypeFXList.xsd").replace(
        "</xs:schema>",
        "<xs:complexType name=\"BaseAssetType\"/></xs:schema>",
    );
    fs::write(schemas.join("CnC3Types.xsd"), schema).unwrap();
    let input = root.join("inherited-fx.xml");
    fs::copy(fixtures.join("inherited-fx.xml"), &input).unwrap();
    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    assert_eq!(manifest.assets.len(), 4);
    let mut payload = &stream.files.bin[4..];
    let mut relocations = &stream.files.relo[4..];
    for entry in manifest.assets {
        let filename = format!(
            "{:08x}.{:08x}.{:08x}.{:08x}.asset",
            entry.id.type_id, entry.type_hash, entry.id.instance_id, entry.instance_hash
        );
        let ea = fs::read(fixtures.join("assets").join(&filename)).unwrap();
        let bytes = entry.chunk_sizes.instance as usize;
        let relo_bytes = entry.chunk_sizes.relocations as usize;
        let (current, remaining) = payload.split_at(bytes);
        let (relo, remaining_relo) = relocations.split_at(relo_bytes);
        assert_eq!(current, &ea[32..32 + bytes], "{filename}");
        assert_eq!(relo, &ea[32 + bytes..32 + bytes + relo_bytes], "{filename}");
        payload = remaining;
        relocations = remaining_relo;
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inherited_experience_level_payload_matches_ea() {
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    let schema = include_str!("../schemas/ra3/xsd/AssetTypeExperienceLevelTemplate.xsd")
        .lines()
        .filter(|line| !line.contains("schemaLocation="))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "</xs:schema>",
            r#"
              <xs:complexType name="BaseInheritableAsset"/>
              <xs:complexType name="Color4f"/>
              <xs:simpleType name="WeakReference"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="GameObjectWeakRef"><xs:restriction base="WeakReference"/></xs:simpleType>
              <xs:simpleType name="UpgradeTemplateWeakRef"><xs:restriction base="WeakReference"/></xs:simpleType>
            </xs:schema>"#,
        );
    fs::write(schemas.join("CnC3Types.xsd"), schema).unwrap();
    let input = root.join("rank.xml");
    fs::write(
        &input,
        include_bytes!("fixtures/inherited-experience/rank.xml"),
    )
    .unwrap();
    fs::create_dir(root.join("base")).unwrap();
    fs::write(
        root.join("base/template.xml"),
        include_bytes!("fixtures/inherited-experience/base/template.xml"),
    )
    .unwrap();

    let stream = compile_static(&input, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let mut payload = &stream.files.bin[4..];
    let mut relocations = &stream.files.relo[4..];
    for asset in &manifest.assets {
        let (current, remaining) = payload.split_at(asset.chunk_sizes.instance as usize);
        payload = remaining;
        let (relo, remaining) = relocations.split_at(asset.chunk_sizes.relocations as usize);
        relocations = remaining;
        if asset.name == b"ExperienceLevelTemplate:RankDerived" {
            let ea = include_bytes!("fixtures/inherited-experience/derived.asset");
            assert_eq!(current, &ea[32..32 + current.len()]);
            assert_eq!(relo, &ea[32 + current.len()..]);
            return;
        }
    }
    panic!("missing derived experience level");
}

#[test]
fn links_polymorphic_render_models_like_ea() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/render-link");
    let stream = compile_static(&root.join("render-link.xml"), &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let ea = Manifest::parse(include_bytes!("fixtures/render-link/render-link.manifest")).unwrap();
    let index = manifest
        .assets
        .iter()
        .position(|asset| asset.name == b"GameObject:RenderLinkProbe")
        .unwrap();
    let actual = &manifest.assets[index];
    let expected = ea
        .assets
        .iter()
        .find(|asset| asset.id == actual.id)
        .unwrap();
    assert_eq!(
        actual.references.iter().collect::<Vec<_>>(),
        expected.references.iter().collect::<Vec<_>>()
    );
    assert_eq!(actual.type_hash, expected.type_hash);
    let payload_start = 4 + manifest.assets[..index]
        .iter()
        .map(|asset| asset.chunk_sizes.instance as usize)
        .sum::<usize>();
    let payload_len = actual.chunk_sizes.instance as usize;
    let oracle = include_bytes!("fixtures/render-link/render-link.asset");
    assert_eq!(
        &stream.files.bin[payload_start..payload_start + payload_len],
        &oracle[32..32 + payload_len]
    );
}

#[test]
fn maps_link_worldbuilder_models_and_keep_local_overrides() {
    let root = scratch_root();
    let map = root.join("map.xml");
    let assets = root.join("WorldBuilder.xml");
    fs::create_dir(root.join("Data")).unwrap();
    fs::create_dir_all(root.join("Schemas/xsd")).unwrap();
    fs::write(
        root.join("Schemas/xsd/CnC3Types.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xas="uri:ea.com:eala:asset:schema">
        <xs:simpleType name="WeakReference"><xs:restriction base="xs:string"/></xs:simpleType>
        <xs:simpleType name="GameObjectWeakRef" xas:refType="GameObject"><xs:restriction base="WeakReference"/></xs:simpleType>
        <xs:complexType name="ToppleUpdateModuleData"><xs:attribute name="StumpId" type="GameObjectWeakRef"/></xs:complexType>
        <xs:complexType name="GameObject"><xs:sequence>
          <xs:element name="Draws" minOccurs="0"><xs:complexType><xs:choice>
            <xs:element name="PropDraw"/>
          </xs:choice></xs:complexType></xs:element>
          <xs:element name="Behaviors" minOccurs="0"><xs:complexType><xs:choice maxOccurs="unbounded">
            <xs:element name="ToppleUpdate" type="ToppleUpdateModuleData"/>
          </xs:choice></xs:complexType></xs:element>
          <xs:element name="Body"><xs:complexType><xs:choice>
            <xs:element name="PropBody"/>
          </xs:choice></xs:complexType></xs:element>
        </xs:sequence><xs:attribute name="EditorName" type="xs:string"/></xs:complexType>
        </xs:schema>"#,
    )
    .unwrap();
    fs::write(
        &assets,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <W3DContainer id="StockModel"/>
        <GameObject id="Prop" EditorName="Stock"><Body><PropBody id="Body"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = compile_static(&assets, &root, &root).unwrap();
    fs::write(root.join("worldbuilder.manifest"), &stock.manifest).unwrap();
    fs::write(
        root.join("Data/base-props.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <GameObject id="Prop" EditorName="Stock">
            <Behaviors>
                <ToppleUpdate id="Removed" StumpId="Unwanted"/>
                <ToppleUpdate id="Replaced" StumpId="Unwanted"/>
            </Behaviors>
            <Body><PropBody id="Body"/></Body>
        </GameObject>
        <GameObject id="Unwanted"><Body><PropBody id="Body"/></Body></GameObject>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("Data/shared.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="all" source="props.xml"/></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("Data/props.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xai="uri:ea.com:eala:asset:instance">
        <Includes><Include type="instance" source="base-props.xml"/></Includes>
        <GameObject id="Prop" inheritFrom="Prop" EditorName="Map">
            <Draws><PropDraw id="Draw" Model="StockModel"/></Draws>
            <Behaviors>
                <ToppleUpdate id="Removed" xai:joinAction="Remove"/>
                <ToppleUpdate id="Replaced" StumpId="Stump" xai:joinAction="Replace"/>
                <ToppleUpdate id="Added" StumpId="Stump" xai:joinAction="Append"/>
            </Behaviors>
        </GameObject>
        <GameObject id="Stump"><Body><PropBody id="Body"/></Body></GameObject>
        <MusicPalette id="Palette"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        &map,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes>
            <Include type="instance" source="DATA:base-props.xml"/>
            <Include type="instance" source="DATA:shared.xml"/>
        </Includes>
        <GameMap id="Map">
            <Prop ThingTemplate="Prop"><Position x="0" y="0" z="0"/></Prop>
            <WorldDict><AssetIdProperty Key="musicZone" Value="Palette"/></WorldDict>
        </GameMap>
        </AssetDeclaration>"#,
    )
    .unwrap();

    let stream = compile_map(&map, &root, &root).unwrap();
    let actual = Manifest::parse(&stream.manifest).unwrap();
    let expected = Manifest::parse(&stock.manifest).unwrap();
    let stock_model = expected
        .assets
        .iter()
        .find(|a| a.name == b"W3DContainer:StockModel")
        .unwrap();
    let stock_prop = expected
        .assets
        .iter()
        .find(|a| a.name == b"GameObject:Prop")
        .unwrap();
    let map_prop = actual
        .assets
        .iter()
        .find(|a| a.id == stock_prop.id)
        .unwrap();
    assert_eq!(actual.assets.len(), 5);
    let mut checksum_data = Vec::new();
    for entry in &actual.assets {
        for value in [
            entry.id.type_id,
            entry.type_hash,
            entry.id.instance_id,
            entry.instance_hash,
            entry.references.iter().len() as u32,
        ] {
            checksum_data.extend(value.to_le_bytes());
        }
    }
    checksum_data.resize(256, 0);
    let checksum = binary_asset_builder::hash::fast_hash(&checksum_data);
    assert_eq!(actual.stream_checksum, checksum);
    for bytes in [&stream.files.bin, &stream.files.imp, &stream.files.relo] {
        assert_eq!(bytes[..4], checksum.to_le_bytes());
    }
    let inherited = &actual.assets[0];
    assert_eq!(inherited.id, stock_model.id);
    assert_eq!(inherited.instance_hash, stock_model.instance_hash);
    assert_eq!(inherited.source_file_name, stock_model.source_file_name);
    assert_eq!(
        inherited.chunk_sizes,
        binary_asset_builder::manifest::ChunkSizes {
            instance: 0,
            relocations: 0,
            imports: 0
        }
    );
    assert_eq!(inherited.tokenized, Some(0));
    assert_eq!(
        actual.total_instance_data_size as usize,
        stream.files.bin.len() - 4 + stock_model.chunk_sizes.instance as usize
    );
    assert!(
        actual
            .assets
            .iter()
            .any(|asset| asset.name == b"GameObject:Stump")
    );
    assert!(
        actual
            .assets
            .iter()
            .any(|asset| asset.name == b"MusicPalette:Palette")
    );
    assert_eq!(map_prop.instance_hash, stock_prop.instance_hash);
    assert_eq!(
        map_prop.references.iter().collect::<Vec<_>>(),
        [stock_model.id]
    );
    assert_eq!(actual.referenced_manifests.len(), 1);
    assert!(actual.referenced_manifests[0].is_patch);
    assert_eq!(
        actual.referenced_manifests[0].path,
        b"worldbuilder.11.manifest"
    );

    // With both declarations included directly as instances, EA promotes the first one.
    let direct_includes = fs::read_to_string(&map)
        .unwrap()
        .replace("DATA:shared.xml", "DATA:props.xml");
    fs::write(&map, direct_includes).unwrap();
    let stream = compile_map(&map, &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let prop = manifest
        .assets
        .iter()
        .find(|asset| asset.id == stock_prop.id)
        .unwrap();
    assert_eq!(prop.source_file_name, b"DATA:data/base-props.xml");
}

#[test]
fn map_inheritance_uses_the_first_direct_instance_include() {
    let root = scratch_root();
    copy_bundled_sdk_schema(Path::new(env!("CARGO_MANIFEST_DIR")), &root);
    let stock = compile_static_without_includes(&root);
    fs::write(root.join("worldbuilder.manifest"), stock.manifest).unwrap();
    let declaration = |body: &str| {
        format!("<AssetDeclaration xmlns=\"uri:ea.com:eala:asset\">{body}</AssetDeclaration>")
    };
    fs::write(root.join("base.xml"), declaration(r#"
        <GameObject id="Parent" EnergyProduction="11"><Body><PropBody id="Body"/></Body></GameObject>
    "#)).unwrap();
    fs::write(
        root.join("override.xml"),
        declaration(
            r#"
        <Includes><Include type="instance" source="base.xml"/></Includes>
        <GameObject id="Parent" inheritFrom="Parent" EnergyProduction="22"/>
    "#,
        ),
    )
    .unwrap();
    let map = root.join("map.xml");
    let compile = |sources: &[&str]| {
        let includes: String = sources
            .iter()
            .map(|source| format!(r#"<Include type="instance" source="{source}"/>"#))
            .collect();
        fs::write(
            &map,
            declaration(&format!(
                r#"
            <Includes>{includes}</Includes>
            <GameObject id="Parent" inheritFrom="Parent"/>
        "#
            )),
        )
        .unwrap();
        compile_map(&map, &root, &root).unwrap().files.bin
    };
    let base = compile(&["base.xml"]);
    let overridden = compile(&["override.xml"]);
    assert_ne!(base, overridden);
    assert_eq!(base, compile(&["base.xml", "override.xml"]));
    assert_eq!(overridden, compile(&["override.xml", "base.xml"]));
}

#[test]
fn map_inheritance_removes_choice_modules_by_id_even_with_an_unknown_tag() {
    let root = scratch_root();
    copy_bundled_sdk_schema(Path::new(env!("CARGO_MANIFEST_DIR")), &root);
    let stock = compile_static_without_includes(&root);
    fs::write(root.join("worldbuilder.manifest"), stock.manifest).unwrap();
    let map = root.join("map.xml");
    let compile = |module: &str| {
        fs::write(
            &map,
            format!(
                r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset" xmlns:xai="uri:ea.com:eala:asset:instance">
                <GameObject id="Parent">
                    <Body><ActiveBody id="Body" MaxHealth="100"/></Body>
                    <Behaviors><StealthDetectorUpdate id="Detector" DetectionRange="25"/></Behaviors>
                </GameObject>
                <GameObject id="Derived" inheritFrom="Parent">
                    <Behaviors>{module}</Behaviors>
                </GameObject>
                </AssetDeclaration>"#
            ),
        )
        .unwrap();
        compile_map(&map, &root, &root)
    };
    let known =
        compile(r#"<StealthDetectorUpdate id="Detector" xai:joinAction="Remove"/>"#).unwrap();
    let unknown = compile(r#"<UnknownBehavior id="Detector" xai:joinAction="Remove"/>"#).unwrap();
    let absent = compile(r#"<UnknownBehavior id="Absent" xai:joinAction="Remove"/>"#).unwrap();
    let unchanged = compile("").unwrap();
    assert_eq!(unknown.manifest, known.manifest);
    assert_eq!(unknown.files.bin, known.files.bin);
    assert_eq!(unknown.files.relo, known.files.relo);
    assert_eq!(unknown.files.imp, known.files.imp);
    assert_eq!(absent.manifest, unchanged.manifest);
    assert_eq!(absent.files.bin, unchanged.files.bin);
    assert_ne!(unknown.files.bin, unchanged.files.bin);
    let error = compile(r#"<UnknownBehavior id="Detector"/>"#)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("unexpected UnknownBehavior in Behaviors")
    );
}

#[test]
fn map_missing_nested_include_names_map_and_source() {
    let root = scratch_root();
    let map = root.join("map.xml");
    fs::write(
        &map,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="all" source="overrides.xml"/></Includes>
        <GameMap id="Map"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    fs::write(
        root.join("overrides.xml"),
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
        <Includes><Include type="instance" source="DATA:missing.xml"/></Includes>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let stock = compile_static_without_includes(&root);
    fs::write(root.join("worldbuilder.manifest"), stock.manifest).unwrap();
    let error = compile_map(&map, &root, &root).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    let message = error.to_string();
    for expected in ["map.xml", "overrides.xml", "DATA:missing.xml"] {
        assert!(message.contains(expected), "{message}");
    }
}

fn compile_static_without_includes(root: &Path) -> binary_asset_builder::compile::CompiledStream {
    let source = root.join("stock.xml");
    fs::write(
        &source,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><W3DContainer id="Stock"/></AssetDeclaration>"#,
    )
    .unwrap();
    compile_static(&source, root, root).unwrap()
}

#[test]
fn sdk_map_publishing_preserves_sources_and_previous_stream_on_failure() {
    let root = scratch_root();
    let maps = root.join("Mods/Test/Misc/Data/Maps");
    let map = maps.join("MapOne");
    let source = map.join("map.xml");
    let xml = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><GameMap id="MapOne"/></AssetDeclaration>"#;
    fs::create_dir_all(&map).unwrap();
    fs::write(&source, xml).unwrap();
    let stock = compile_static(&source, &root, &root).unwrap();
    fs::write(root.join("worldbuilder.manifest"), &stock.manifest).unwrap();
    fs::write(map.join("MapOne.map"), b"terrain").unwrap();
    fs::create_dir(maps.join("PrecompiledMap")).unwrap();
    for ignored in ["Official/OriginalMap", "INGORE/ArchivedMap"] {
        let path = maps.join(ignored);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("map.xml"), "<invalid").unwrap();
    }

    for _ in 0..2 {
        assert_eq!(compile_sdk_maps(&maps, &root, &root, &maps).unwrap(), 1);
    }
    let path = map.join("map_mod.manifest");
    let prior = fs::read(&path).unwrap();
    check_linked_files(&path, &Manifest::parse(&prior).unwrap()).unwrap();
    assert_eq!(fs::read(map.join("map.version")).unwrap(), b"_mod\r\n");
    assert_eq!(fs::read(map.join("MapOne.map")).unwrap(), b"terrain");
    assert_eq!(fs::read_to_string(&source).unwrap(), xml);
    assert!(!maps.join("PrecompiledMap/map.version").exists());

    fs::write(&source, "<invalid").unwrap();
    assert!(compile_sdk_maps(&maps, &root, &root, &maps).is_err());
    assert_eq!(fs::read(&path).unwrap(), prior);
    assert_eq!(fs::read(map.join("map.version")).unwrap(), b"_mod\r\n");
    check_linked_files(&path, &Manifest::parse(&prior).unwrap()).unwrap();
}

#[test]
fn sdk_map_cache_rebuilds_only_affected_maps() {
    use binary_asset_builder::compile::compile_sdk_map_overrides;

    let root = scratch_root();
    let maps = root.join("Mods/Test/Misc/Data/Maps/Official");
    let first = maps.join("First");
    let second = maps.join("Second");
    let xml = |id| {
        format!(
            r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><GameMap id="{id}"/></AssetDeclaration>"#
        )
    };
    for (directory, id) in [(&first, "First"), (&second, "Second")] {
        fs::create_dir_all(directory).unwrap();
        fs::write(directory.join("map.xml"), xml(id)).unwrap();
    }
    let first_source = first.join("assets.xml");
    fs::rename(first.join("map.xml"), &first_source).unwrap();
    fs::write(first.join("map.xml"), r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><Includes><Include type="all" source="assets.xml"/></Includes></AssetDeclaration>"#).unwrap();
    let stock = compile_static(&first.join("map.xml"), &root, &root).unwrap();
    let reference = root.join("worldbuilder.manifest");
    fs::write(&reference, &stock.manifest).unwrap();
    let build = |skip| compile_sdk_map_overrides(&maps, &root, &root, &maps, None, skip).unwrap();

    assert_eq!(build(false), 2);
    assert_eq!(build(true), 0);
    fs::write(&reference, &stock.manifest).unwrap();
    assert_eq!(build(true), 0);
    fs::write(&first_source, xml("FirstChanged")).unwrap();
    assert_eq!(build(true), 1);
    assert_eq!(build(true), 0);

    fs::remove_file(second.join("map_mod.relo")).unwrap();
    assert_eq!(build(true), 1);
    assert_eq!(build(true), 0);
    let stock = compile_static(&first.join("map.xml"), &root, &root).unwrap();
    fs::write(reference, stock.manifest).unwrap();
    assert_eq!(build(true), 2);
    assert_eq!(build(false), 2);
}

#[test]
fn sdk_map_skip_preserves_complete_versioned_streams_and_builds_partial_ones() {
    let root = scratch_root();
    let maps = root.join("Mods/Test/Misc/Data/Maps/Official");
    let complete = maps.join("Precompiled");
    let broken = maps.join("Broken");
    let partial = maps.join("Partial");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("map.xml"), "<invalid").unwrap();
    fs::create_dir_all(&complete).unwrap();
    fs::create_dir_all(&partial).unwrap();
    fs::write(complete.join("map.xml"), "<invalid").unwrap();
    for extension in ["bin", "imp", "manifest", "RELO"] {
        fs::write(complete.join(format!("map.1.12.{extension}")), b"existing").unwrap();
    }

    let source = partial.join("MAP.XML");
    let xml = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><GameMap id="MapOne"/></AssetDeclaration>"#;
    fs::write(&source, xml).unwrap();
    for extension in ["bin", "imp", "manifest"] {
        fs::write(partial.join(format!("map.1.12.{extension}")), b"partial").unwrap();
    }
    fs::write(partial.join("map_mod.relo"), b"different stream").unwrap();
    let stock = compile_static(&source, &root, &root).unwrap();
    fs::write(root.join("worldbuilder.manifest"), &stock.manifest).unwrap();

    let build = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-maps-sdk")
            .arg(&maps)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--references")
            .arg(&root)
            .arg("--output")
            .arg(&maps)
            .arg("--skip-precompiled")
            .output()
            .unwrap()
    };
    let result = build();
    let errors = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{errors}");
    assert!(
        errors.contains("Error: Map 'Broken' failed to compile."),
        "{errors}"
    );
    assert!(!broken.join("map.version").exists());
    let manifest = partial.join("map_mod.manifest");
    check_linked_files(
        &manifest,
        &Manifest::parse(&fs::read(&manifest).unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!complete.join("map_mod.manifest").exists());
    assert_eq!(
        fs::read(complete.join("map.1.12.RELO")).unwrap(),
        b"existing"
    );
    let repeat = build();
    assert!(
        repeat.status.success(),
        "{}",
        String::from_utf8_lossy(&repeat.stderr)
    );
    assert!(String::from_utf8_lossy(&repeat.stdout).contains("Compiled 0 map override streams"));
}

#[cfg(windows)]
#[test]
fn sdk_map_config_builds_relative_and_external_paths_in_place() {
    let root = scratch_root();
    let sdk = root.join("RA3 MOD SDK");
    let mod_dir = sdk.join("Mods/Reborn");
    let default = mod_dir.join("Misc/Data/Maps/Official");
    let relative = mod_dir.join("Data/Maps/Official");
    let second = mod_dir.join("Data/Other Maps");
    let external = root.join("External Maps");
    let xml = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
      <Includes><Include type="all" source="DATA:Shared.xml"/></Includes>
      <GameMap id="ProbeMap"/>
    </AssetDeclaration>"#;
    let shared = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
      <Video id="Clip" Filename="clip.bik"/>
    </AssetDeclaration>"#;
    for (directory, name) in [
        (&default, "ProbeMap"),
        (&relative, "First"),
        (&second, "Second"),
        (&external, "ProbeMap"),
    ] {
        let map = directory.join(name);
        fs::create_dir_all(&map).unwrap();
        fs::write(map.join("map.xml"), xml).unwrap();
    }
    fs::write(mod_dir.join("Data/Shared.xml"), shared).unwrap();
    let stock = compile_static(&mod_dir.join("Data/Shared.xml"), &sdk, &root).unwrap();
    fs::write(root.join("worldbuilder.manifest"), stock.manifest).unwrap();

    let build = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-maps-sdk")
            .arg(&default)
            .arg("--sdk-root")
            .arg(&sdk)
            .arg("--references")
            .arg(&root)
            .arg("--output")
            .arg(&default)
            .arg("--skip-precompiled")
            .output()
            .unwrap()
    };
    let result = build();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("Compiled 1 map override streams"));
    let default_backup = mod_dir.join("Default Maps");
    fs::rename(&default, &default_backup).unwrap();
    for map in [second.join("fIRSt"), default.join("FIRST")] {
        fs::create_dir_all(&map).unwrap();
        fs::write(map.join("map.xml"), "<invalid").unwrap();
    }
    fs::create_dir_all(default.join("Fallback")).unwrap();
    fs::write(default.join("Fallback/map.xml"), xml).unwrap();

    let config = mod_dir.join("mapdir.toml");
    let external_path = external
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    fs::write(
        &config,
        format!("\u{feff}data/maps/official/\r\n\r\nDATA\\Other Maps\\\r\n{external_path}\r\n"),
    )
    .unwrap();
    let result = build();
    assert!(result.status.success(), "{result:?}");
    let log = String::from_utf8_lossy(&result.stdout);
    assert!(log.contains("Compiled 4 map override streams"));
    assert_eq!(log.matches("Skipping duplicate").count(), 2);
    assert!(!second.join("fIRSt/map.version").exists());
    assert!(!default.join("FIRST/map.version").exists());
    assert!(
        String::from_utf8_lossy(&result.stderr).is_empty(),
        "{result:?}"
    );
    for directory in [
        relative.join("First"),
        second.join("Second"),
        external.join("ProbeMap"),
        default.join("Fallback"),
    ] {
        let path = directory.join("map_mod.manifest");
        let data = fs::read(&path).unwrap();
        check_linked_files(&path, &Manifest::parse(&data).unwrap()).unwrap();
        assert!(directory.join("map.version").is_file());
    }
    let external_manifest = fs::read(external.join("ProbeMap/map_mod.manifest")).unwrap();
    let external_manifest = Manifest::parse(&external_manifest).unwrap();
    let external_source = fs::canonicalize(external.join("ProbeMap/map.xml")).unwrap();
    let external_source = external_source
        .to_str()
        .unwrap()
        .strip_prefix(r"\\?\")
        .unwrap();
    assert!(
        external_manifest
            .assets
            .iter()
            .any(|asset| asset.source_file_name == external_source.as_bytes())
    );
    for extension in ["bin", "imp", "relo"] {
        let path = format!("ProbeMap/map_mod.{extension}");
        assert_eq!(
            fs::read(external.join(&path)).unwrap(),
            fs::read(default_backup.join(&path)).unwrap(),
            "{extension}"
        );
    }
    assert!(String::from_utf8_lossy(&build().stdout).contains("Compiled 0 map override streams"));

    fs::create_dir_all(mod_dir.join("Empty")).unwrap();
    for (text, expected) in [
        ("Empty\n../Outside", "expected a mod-relative or full path"),
        ("Empty\nMissing", "cannot open map directory"),
        (
            "Empty\nEmpty\nEmpty\nEmpty",
            "at most three map directories",
        ),
    ] {
        fs::write(&config, text).unwrap();
        let result = build();
        let errors = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{result:?}");
        assert!(
            errors.contains("mapdir.toml") && errors.contains(expected),
            "{errors}"
        );
    }
}

#[cfg(windows)]
#[test]
fn sdk_map_overrides_preserve_streams_through_a_linked_mod_or_map_tree() {
    let root = scratch_root();
    let sdk = root.join("RA3 MOD SDK");
    let mod_dir = sdk.join("Mods/Reborn");
    let maps = mod_dir.join("Misc/Data/Maps/Official");
    let source = maps.join("ProbeMap/map.xml");
    let data = mod_dir.join("Data");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(
        &source,
        r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset">
            <Includes><Include type="all" source="DATA:SharedMapVideo.xml"/></Includes>
            <GameMap id="ProbeMap"/>
        </AssetDeclaration>"#,
    )
    .unwrap();
    let shared = r#"<AssetDeclaration xmlns="uri:ea.com:eala:asset"><Video id="Shared" Filename="shared.bik"/></AssetDeclaration>"#;
    fs::write(data.join("SharedMapVideo.xml"), shared).unwrap();
    let stock = compile_static_without_includes(&root);
    fs::write(root.join("worldbuilder.manifest"), stock.manifest).unwrap();

    let build = |output: &Path| {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-maps-sdk")
            .arg(&maps)
            .arg("--sdk-root")
            .arg(sdk.join("."))
            .arg("--references")
            .arg(&root)
            .arg("--output")
            .arg(output)
            .arg("--skip-precompiled")
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result);
        assert!(
            result
                .stdout
                .ends_with(b"Compiled 1 map override streams with Rust\n"),
            "{:?}",
            result
        );
        ["manifest", "bin", "imp", "relo"].map(|extension| {
            fs::read(output.join(format!("ProbeMap/map_mod.{extension}"))).unwrap()
        })
    };
    let regular = build(&root.join("regular"));
    let external = root.join("OneDrive/CNC Files");
    fs::create_dir_all(&external).unwrap();
    let linked_mod = external.join("Reborn");
    fs::rename(&mod_dir, &linked_mod).unwrap();
    junction(&mod_dir, &linked_mod);
    assert_eq!(build(&root.join("linked-mod")), regular);
    let configured_maps = external.join("Additional Maps");
    let configured_map = configured_maps.join("ProbeMap");
    fs::create_dir_all(&configured_map).unwrap();
    fs::copy(&source, configured_map.join("map.xml")).unwrap();
    let config = mod_dir.join("mapdir.toml");
    fs::write(&config, configured_maps.to_str().unwrap()).unwrap();
    assert_eq!(
        binary_asset_builder::compile::compile_sdk_map_overrides(
            &maps, &sdk, &root, &maps, None, true
        )
        .unwrap(),
        1
    );
    for (extension, expected) in ["bin", "imp", "relo"].into_iter().zip(&regular[1..]) {
        assert_eq!(
            &fs::read(configured_map.join(format!("map_mod.{extension}"))).unwrap(),
            expected,
        );
    }
    fs::remove_file(config).unwrap();
    let unrelated = external.join("Unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("SharedMapVideo.xml"), shared).unwrap();
    fs::rename(&data, mod_dir.join("OriginalData")).unwrap();
    junction(&data, &unrelated);
    let error = compile_map(&source, &sdk, &root).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("path lies outside the data root")
    );
    assert!(
        compile_sdk_maps(
            &linked_mod.join("Misc/Data/Maps/Official"),
            &sdk,
            &root,
            &maps
        )
        .is_err()
    );
    fs::remove_dir(&data).unwrap();
    fs::rename(mod_dir.join("OriginalData"), &data).unwrap();
    fs::remove_dir(&mod_dir).unwrap();
    fs::rename(&linked_mod, &mod_dir).unwrap();

    let linked_maps = external.join("Official");
    fs::rename(&maps, &linked_maps).unwrap();
    junction(&maps, &linked_maps);
    assert_eq!(build(&root.join("linked-official")), regular);
    fs::remove_dir(&maps).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inherited_stance_reference_omits_schema_ordinal() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inherited-stance");
    let root = scratch_root();
    let schemas = root.join("Schemas/xsd");
    fs::create_dir_all(&schemas).unwrap();
    fs::write(
        schemas.join("CnC3Types.xsd"),
        r#"
        <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:complexType name="GameObject">
                <xs:sequence>
                    <xs:element name="Behaviors" type="Behaviors"/>
                    <xs:element name="Body" type="Body"/>
                </xs:sequence>
            </xs:complexType>
            <xs:complexType name="Behaviors"><xs:choice maxOccurs="unbounded">
                <xs:element name="StancesBehavior" type="StancesBehavior"/>
            </xs:choice></xs:complexType>
            <xs:complexType name="StancesBehavior">
                <xs:attribute name="StanceTemplate" type="AssetReference"/>
            </xs:complexType>
            <xs:complexType name="Body"><xs:sequence>
                <xs:element name="ImmortalBody" type="ImmortalBody"/>
            </xs:sequence></xs:complexType>
            <xs:complexType name="ImmortalBody"/>
        </xs:schema>
    "#,
    )
    .unwrap();
    for name in [
        "stance-base.xml",
        "derived-stance.xml",
        "stance-library.xml",
        "stance-library.manifest",
    ] {
        fs::copy(fixtures.join(name), root.join(name)).unwrap();
    }
    let stream = compile_static(&root.join("derived-stance.xml"), &root, &root).unwrap();
    let manifest = Manifest::parse(&stream.manifest).unwrap();
    let index = manifest
        .assets
        .iter()
        .position(|asset| asset.name == b"GameObject:StanceDerived")
        .unwrap();
    let external = Manifest::parse(include_bytes!(
        "fixtures/inherited-stance/stance-library.manifest"
    ))
    .unwrap();
    let stance = &external.assets[0];
    let derived = &manifest.assets[index];
    assert!(derived.references.iter().eq([stance.id]));
    let start = 4 + manifest.assets[..index]
        .iter()
        .map(|asset| asset.chunk_sizes.instance as usize)
        .sum::<usize>();
    let size = derived.chunk_sizes.instance as usize;
    let ea = include_bytes!("fixtures/inherited-stance/942fff2d.cb8d0980.e02eaed7.fd668405.asset");
    assert_eq!(&stream.files.bin[start..start + size], &ea[32..32 + size]);
}

#[test]
fn polymorphic_audio_imports_match_ea_and_survive_fix_assets() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio-external");
    let input = fixtures.join("audio-resolved.xml");
    let stream = compile_static(&input, &fixtures, &fixtures).unwrap();
    let native = Manifest::parse(&stream.manifest).unwrap();
    let ea = Manifest::parse(include_bytes!(
        "fixtures/audio-external/audio-resolved.manifest"
    ))
    .unwrap();
    assert_eq!(native.assets.len(), ea.assets.len());
    for asset in &native.assets {
        let expected = ea
            .assets
            .iter()
            .find(|expected| expected.id == asset.id)
            .unwrap();
        assert!(
            asset.references.iter().eq(expected.references.iter()),
            "{}",
            String::from_utf8_lossy(asset.name)
        );
    }
    let root = scratch_root();
    fs::copy(
        fixtures.join("audio-library.manifest"),
        root.join("audio-library.manifest"),
    )
    .unwrap();
    fs::copy(
        fixtures.join("audio-library.manifest"),
        root.join("worldbuilder.manifest"),
    )
    .unwrap();
    let output = root.join("streams");
    binary_asset_builder::compile::write_compiled_stream(&input, &output, stream).unwrap();
    let fixed = binary_asset_builder::fix_assets::fix_assets(
        &output.join("audio-resolved.manifest"),
        &root,
    )
    .unwrap();
    assert_eq!(fixed.assets, ea.assets.len());
}

#[test]
fn sdk_asset_workers_report_the_first_error_in_traversal_order() {
    let root = scratch_root();
    let input = root.join("Mods/Example/Data/Mod.xml");
    let output = root.join("builtmods");
    fs::create_dir_all(input.parent().unwrap()).unwrap();
    let compile = |declarations: &str, workers: &str| {
        fs::write(
            &input,
            format!("<AssetDeclaration xmlns=\"uri:ea.com:eala:asset\">{declarations}</AssetDeclaration>"),
        )
        .unwrap();
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_binary-asset-builder"))
            .arg("compile-static-sdk")
            .arg(&input)
            .arg("--sdk-root")
            .arg(&root)
            .arg("--output")
            .arg(&output)
            .env("BAB_ASSET_WORKERS", workers)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(!output.join("mods/example/data/mod.manifest").exists());
        String::from_utf8(result.stderr).unwrap()
    };

    let animation = r#"<W3DAnimation id="Broken" NumFrames="1" FrameRate="30"/>"#;
    let unsupported = r#"<UnsupportedWorkerFixture id="Unsupported"/>"#;
    for (declarations, first_error) in [
        (format!("{animation}{unsupported}"), "Channels"),
        (
            format!("{unsupported}{animation}"),
            "UnsupportedWorkerFixture",
        ),
    ] {
        let serial = compile(&declarations, "1");
        assert!(serial.contains(first_error), "{serial}");
        assert_eq!(compile(&declarations, "4"), serial);
    }
}
