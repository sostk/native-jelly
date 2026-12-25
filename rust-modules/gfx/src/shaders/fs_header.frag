// A page's content under the page's header: blurred more and more towards the top of the screen, and
// a little fainter. One quad over the whole header, in one pass.
//
// The source is the retained backdrop image (the header's content drawn at a quarter of the resolution
// and filtered, gfx.rs's `blur_snapshot_direct`), which has ONE blur radius. The radius grows with
// `soft` here: two rings of four taps whose distance rises from nothing to `u_reach`. Where the blur
// has no coverage the sharp content shows, so there is no line to see.
//
// `v_p.y` runs down from the quad's centre. `u_cover` and `u_soft` are both (offset, slope) in it.
precision mediump float;
varying highp vec2 v_cuv;
varying highp vec2 v_p;
uniform sampler2D u_tex;
uniform highp vec2 u_cover;   // coverage: 0 where the content is sharp, 1 where the blur has taken over
uniform highp vec2 u_soft;    // how far the content has softened, 0 to 1
uniform highp vec2 u_reach;   // the outer taps' reach at `soft` 1, in texture coordinates
uniform highp vec2 u_across;  // 1 / the quad's size
uniform vec3 u_ground[4];     // the page's ground at the quad's corners: top left and right, bottom left and right
uniform float u_veil;         // the ground's share at `soft` 1
uniform float u_alpha;        // the whole effect's opacity
uniform float u_source_alpha;
uniform vec3 u_source_ground;
void main(){
  float cover = clamp(u_cover.x + u_cover.y * v_p.y, 0.0, 1.0);
  float soft = clamp(u_soft.x + u_soft.y * v_p.y, 0.0, 1.0);
  highp vec2 r = u_reach * soft;
  highp vec2 d = r * 0.7071;
  highp vec2 n = r * 0.5;
  vec3 c = texture2D(u_tex, v_cuv + vec2(r.x, 0.0)).rgb + texture2D(u_tex, v_cuv - vec2(r.x, 0.0)).rgb
         + texture2D(u_tex, v_cuv + vec2(0.0, r.y)).rgb + texture2D(u_tex, v_cuv - vec2(0.0, r.y)).rgb
         + texture2D(u_tex, v_cuv + d).rgb + texture2D(u_tex, v_cuv - d).rgb
         + texture2D(u_tex, v_cuv + vec2(d.x, -d.y)).rgb + texture2D(u_tex, v_cuv + vec2(-d.x, d.y)).rgb;
  vec3 i = texture2D(u_tex, v_cuv + vec2(n.x, 0.0)).rgb + texture2D(u_tex, v_cuv - vec2(n.x, 0.0)).rgb
         + texture2D(u_tex, v_cuv + vec2(0.0, n.y)).rgb + texture2D(u_tex, v_cuv - vec2(0.0, n.y)).rgb;
  c = c * 0.0725 + i * 0.105;
  c = mix(u_source_ground, c, u_source_alpha);
  vec2 at = v_p * u_across + 0.5;
  vec3 ground = mix(mix(u_ground[0], u_ground[1], at.x), mix(u_ground[2], u_ground[3], at.x), at.y);
  // `poster_grid::ease`'s curve.
  c = mix(c, ground, u_veil * soft * soft * (3.0 - 2.0 * soft));
  gl_FragColor = vec4(plx_dither(c), cover * u_alpha);
}
