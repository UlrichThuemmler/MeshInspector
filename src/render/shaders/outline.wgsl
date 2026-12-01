// Outline-Post-Pass: liest das ID-Bild und zeichnet Kanten, an denen die ID wechselt und
// eine Seite ein selektiertes oder das gehoverte Mesh ist. Kein Geometrie-Pass, kein Stencil —
// der ID-Buffer liegt sowieso vor. Wird mit Alpha über das aufgelöste Bild gelegt.
//
// Selektierte Meshes tragen im ID-Bild Bit 31 (siehe `id.wgsl`). So braucht die
// Mehrfachselektion keine Liste: Jedes selektierte Mesh bekommt seinen eigenen Umriss,
// auch gegen ein selektiertes Nachbar-Mesh.

struct Outline {
    // Mesh-ID + 1 des gehoverten Meshes, 0 = keins
    hovered: u32,
    // Drei einzelne u32 statt `vec3<u32>`: Der Vektor wäre auf 16 Byte ausgerichtet und
    // machte die Struktur 32 Byte groß — der Buffer (`OutlineUniform`) hat 16.
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

const SELECTED_BIT: u32 = 0x80000000u;

@group(0) @binding(0) var ids: texture_2d<u32>;
@group(0) @binding(1) var<uniform> outline: Outline;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
};

// Ein Dreieck, das den ganzen Viewport überdeckt.
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    var out: VsOut;
    let x = f32(i32(index & 1u) * 4 - 1);
    let y = f32(i32(index >> 1u) * 4 - 1);
    out.clip = vec4<f32>(x, y, 0.0, 1.0);
    return out;
}

const RADIUS: i32 = 2;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(ids));
    let p = vec2<i32>(in.clip.xy);
    let center = textureLoad(ids, p, 0).r;

    var near_selected = false;
    var near_hovered = false;
    for (var dy = -RADIUS; dy <= RADIUS; dy++) {
        for (var dx = -RADIUS; dx <= RADIUS; dx++) {
            let q = clamp(p + vec2<i32>(dx, dy), vec2<i32>(0), dims - vec2<i32>(1));
            let id = textureLoad(ids, q, 0).r;
            if id == center {
                continue;
            }
            if ((id | center) & SELECTED_BIT) != 0u {
                near_selected = true;
            } else if outline.hovered != 0u && (id == outline.hovered || center == outline.hovered) {
                near_hovered = true;
            }
        }
    }

    // Ein einziger Rückgabepfad: Der FXC-Compiler des DX12-Backends akzeptiert kein
    // `discard` als letzte Anweisung („Not all control paths return a value").
    var color = vec4<f32>(0.4, 0.75, 1.0, 0.85);
    if near_selected {
        color = vec4<f32>(1.0, 0.55, 0.15, 1.0);
    } else if !near_hovered {
        discard;
    }
    return color;
}
