#version 330 core
// Proiezione 360 / VR180 / cubemap / EAC / fisheye -> vista in tempo reale.
// Le convenzioni di cubemap ed EAC seguono il filtro v360 di FFmpeg
// (x destra, y GIU', z avanti), cosi' i file di YouTube/Facebook/Insta360 coincidono.
in vec2 v_pos;
out vec4 frag;

uniform sampler2D u_tex;
uniform vec2  u_texsize;      // pixel della texture video
uniform mat3  u_rot;          // vista -> mondo (colonne: destra, su, -avanti)
uniform float u_fovy;         // fov verticale (rad)
uniform float u_aspect;       // larghezza/altezza dell'area di vista
uniform int   u_view;         // 0 rettilinea, 1 stereografica (little planet), 2 fisheye equidistante, 3 piatta
uniform int   u_proj;         // 0 equirect, 1 cubemap, 2 EAC, 3 fisheye sorgente, 4 piatta
uniform vec2  u_range;        // equirect: hfov,vfov (rad); fisheye sorgente: fov (rad) in .x
uniform int   u_stereo;       // 0 mono, 1 top-bottom, 2 side-by-side
uniform int   u_swap;         // scambia occhi
uniform int   u_out;          // 0 un occhio, 1 anaglifo rosso/ciano, 2 split SBS
uniform int   u_eye;          // occhio mostrato in modalita' 0
uniform int   u_cols;         // cubemap: colonne
uniform int   u_rows;         // cubemap: righe
uniform int   u_dir_slot[6];  // direzione (r,l,u,d,f,b) -> slot
uniform int   u_slot_rot[6];  // rotazione per slot (0..3)
uniform float u_zoom;         // vista piatta

const float PI = 3.14159265358979;

vec2 rotFace(vec2 p, int r) {
    if (r == 1) return vec2(-p.y,  p.x);
    if (r == 2) return vec2(-p.x, -p.y);
    if (r == 3) return vec2( p.y, -p.x);
    return p;
}

// direzione ffmpeg (x destra, y giu', z avanti) -> faccia e coordinate [-1,1]
void cubeFace(vec3 v, out vec2 uv, out int slot) {
    float phi = atan(v.x, v.z);
    float theta = asin(clamp(v.y, -1.0, 1.0));
    int dir; float pn;
    if (phi >= -PI*0.25 && phi < PI*0.25)            { dir = 4; pn = phi; }
    else if (phi >= -PI*0.75 && phi < -PI*0.25)      { dir = 1; pn = phi + PI*0.5; }
    else if (phi >= PI*0.25 && phi < PI*0.75)        { dir = 0; pn = phi - PI*0.5; }
    else                                             { dir = 5; pn = phi + ((phi > 0.0) ? -PI : PI); }
    float thr = atan(cos(pn));
    if (theta > thr) dir = 3; else if (theta < -thr) dir = 2;
    if (dir == 0)      uv = vec2(-v.z / v.x,  v.y / v.x);
    else if (dir == 1) uv = vec2(-v.z / v.x, -v.y / v.x);
    else if (dir == 2) uv = vec2(-v.x / v.y, -v.z / v.y);
    else if (dir == 3) uv = vec2( v.x / v.y, -v.z / v.y);
    else if (dir == 4) uv = vec2( v.x / v.z,  v.y / v.z);
    else               uv = vec2( v.x / v.z, -v.y / v.z);
    slot = u_dir_slot[dir];
    uv = rotFace(uv, u_slot_rot[slot]);
}

// Coordinate nell'immagine di un occhio: a in [0,1] da sinistra, b in [0,1] dall'alto.
// ritorna false se il pixel non e' coperto dalla sorgente
bool mapDir(vec3 r, vec2 es, out vec2 ab, out float tpr) {
    // r: mondo GL (x destra, y su, -z avanti) -> ffmpeg
    vec3 f = normalize(vec3(r.x, -r.y, -r.z));
    if (u_proj == 0) {
        float lon = atan(f.x, f.z);
        float lat = asin(clamp(f.y, -1.0, 1.0));
        ab = vec2(lon / u_range.x + 0.5, lat / u_range.y + 0.5);
        tpr = es.x / u_range.x;
        return ab.x >= 0.0 && ab.x <= 1.0 && ab.y >= 0.0 && ab.y <= 1.0;
    } else if (u_proj == 1 || u_proj == 2) {
        vec2 uv; int slot;
        cubeFace(f, uv, slot);
        float col = float(slot % u_cols), row = float(slot / u_cols);
        float fpx = es.x / float(u_cols);
        if (u_proj == 1) {
            vec2 fl = clamp(uv * 0.5 + 0.5, vec2(0.5 / fpx), vec2(1.0 - 0.5 / fpx));
            ab = vec2((col + fl.x) / float(u_cols), (row + fl.y) / float(u_rows));
            tpr = fpx;
        } else {
            vec2 e = (2.0 / PI) * atan(uv) + 0.5;
            float up = 2.0 / es.x, vp = 2.0 / es.y;
            ab = vec2((e.x + col) * (1.0 - 2.0 * up) / 3.0 + up,
                      e.y * (0.5 - 2.0 * vp) + vp + 0.5 * row);
            tpr = fpx * (2.0 / PI);
        }
        return true;
    } else {
        // fisheye equidistante, centrato, cerchio inscritto sul lato minore dell'occhio
        float th = acos(clamp(f.z, -1.0, 1.0));
        float ph = atan(f.y, f.x);
        float rr = th / (u_range.x * 0.5);
        vec2 sc = vec2(min(1.0, es.y / es.x), min(1.0, es.x / es.y));
        ab = 0.5 + 0.5 * rr * vec2(cos(ph), sin(ph)) * sc;
        tpr = min(es.x, es.y) / u_range.x;
        return rr <= 1.0;
    }
}

vec4 sampleEye(vec3 r, int eye, float ang, bool ok0) {
    vec2 es = u_texsize * vec2(u_stereo == 2 ? 0.5 : 1.0, u_stereo == 1 ? 0.5 : 1.0);
    vec2 ab; float tpr;
    if (!ok0 || !mapDir(r, es, ab, tpr)) return vec4(0.0, 0.0, 0.0, 1.0);
    float lod = max(0.0, log2(max(ang * tpr, 1e-6)));
    int e = (u_swap != 0) ? 1 - eye : eye;
    vec2 off = vec2(u_stereo == 2 ? 0.5 * float(e) : 0.0, u_stereo == 1 ? 0.5 * float(e) : 0.0);
    vec2 sz  = vec2(u_stereo == 2 ? 0.5 : 1.0, u_stereo == 1 ? 0.5 : 1.0);
    vec2 st = off + ab * sz;
    // evita sconfinamenti tra occhi/facce con i mipmap
    vec2 h = 0.5 * exp2(lod) / u_texsize;
    vec2 lo = off + h, hi = off + sz - h;
    st = clamp(st, lo, max(lo, hi));
    return textureLod(u_tex, vec2(st.x, 1.0 - st.y), lod);
}

vec3 viewRay(vec2 p, float aspect, out bool ok) {
    ok = true;
    vec2 q = vec2(p.x * aspect, p.y);
    if (u_view == 0) {
        float th = tan(u_fovy * 0.5);
        return u_rot * normalize(vec3(q.x * th, q.y * th, -1.0));
    }
    float rho = length(q);
    float theta;
    if (u_view == 1) theta = 2.0 * atan(rho * 2.0 * tan(u_fovy * 0.25) * 0.5);
    else             theta = rho * u_fovy * 0.5;
    if (theta > PI) ok = false;
    vec2 d = rho > 1e-6 ? q / rho : vec2(0.0);
    return u_rot * vec3(sin(theta) * d, -cos(theta));
}

vec4 shade(vec2 p, float aspect, int eye) {
    if (u_view == 3 || u_proj == 4) {
        // vista piatta: adatta l'immagine dell'occhio all'area
        vec2 es = u_texsize * vec2(u_stereo == 2 ? 0.5 : 1.0, u_stereo == 1 ? 0.5 : 1.0);
        float ia = es.x / es.y;
        vec2 s = (aspect > ia) ? vec2(ia / aspect, 1.0) : vec2(1.0, aspect / ia);
        vec2 ab = vec2(p.x / (s.x * u_zoom), -p.y / (s.y * u_zoom)) * 0.5 + 0.5;
        bool inside = ab.x >= 0.0 && ab.x <= 1.0 && ab.y >= 0.0 && ab.y <= 1.0;
        int e = (u_swap != 0) ? 1 - eye : eye;
        vec2 off = vec2(u_stereo == 2 ? 0.5 * float(e) : 0.0, u_stereo == 1 ? 0.5 * float(e) : 0.0);
        vec2 sz  = vec2(u_stereo == 2 ? 0.5 : 1.0, u_stereo == 1 ? 0.5 : 1.0);
        vec2 st = off + ab * sz;
        float fl = max(length(dFdx(ab * es)), length(dFdy(ab * es)));
        vec4 c = textureLod(u_tex, vec2(st.x, 1.0 - st.y), max(0.0, log2(max(fl, 1e-6))));
        return inside ? c : vec4(0.0, 0.0, 0.0, 1.0);
    }
    bool ok;
    vec3 r = viewRay(p, aspect, ok);
    float ang = 0.5 * (length(dFdx(r)) + length(dFdy(r)));   // r e' unitario e continuo
    return sampleEye(r, eye, ang, ok);
}

void main() {
    vec2 p = v_pos;
    float aspect = u_aspect;
    if (u_out == 2 && u_stereo != 0) {
        int eye = p.x > 0.0 ? 1 : 0;
        p.x = (p.x - (eye == 1 ? 0.5 : -0.5)) * 2.0;
        frag = vec4(shade(p, aspect * 0.5, eye).rgb, 1.0);
    } else if (u_out == 1 && u_stereo != 0) {
        vec3 l = shade(p, aspect, 0).rgb;
        vec3 r = shade(p, aspect, 1).rgb;
        frag = vec4(l.r, r.g, r.b, 1.0);
    } else {
        frag = vec4(shade(p, aspect, u_eye).rgb, 1.0);
    }
}
