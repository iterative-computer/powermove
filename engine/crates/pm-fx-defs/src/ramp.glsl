uniform float u_blend;
uniform float u_offset;
uniform float u_repeat;
vec3 pm_oklab(vec3 v){
  vec3 c=mix(v/12.92,pow((v+.055)/1.055,vec3(2.4)),step(vec3(.04045),v));
  vec3 l=pow(max(vec3(dot(c,vec3(.4122214708,.5363325363,.0514459929)),dot(c,vec3(.2119034982,.6806995451,.1073969566)),dot(c,vec3(.0883024619,.2817188376,.6299787005))),0.),vec3(1./3.));
  return vec3(dot(l,vec3(.2104542553,.7936177850,-.0040720468)),dot(l,vec3(1.9779984951,-2.4285922050,.4505937099)),dot(l,vec3(.0259040371,.7827717662,-.8086757660)));
}
vec3 pm_from_oklab(vec3 c){
  vec3 l=vec3(dot(c,vec3(1.,.3963377774,.2158037573)),dot(c,vec3(1.,-.1055613458,-.0638541728)),dot(c,vec3(1.,-.0894841775,-1.2914855480)));
  l=l*l*l;
  vec3 v=max(vec3(dot(l,vec3(4.0767416621,-3.3077115913,.2309699292)),dot(l,vec3(-1.2684380046,2.6097574011,-.3413193965)),dot(l,vec3(-.0041960863,-.7034186147,1.7076147010))),0.);
  return clamp(mix(v*12.92,1.055*pow(v,vec3(1./2.4))-.055,step(vec3(.0031308),v)),0.,1.);
}
vec4 pm_blend(vec4 a,vec4 b,float f,float aa){
  if(u_blend>2.5) f=clamp((f-.5)/max(aa,1e-5)+.5,0.,1.);
  else if(u_blend>1.5) f=f*f*(3.-2.*f);
  if(f<=0.) return a;
  if(f>=1.) return b;
  if(u_blend>2.5||(u_blend>.5&&u_blend<=1.5)) return mix(a,b,f);
  return vec4(pm_from_oklab(mix(pm_oklab(a.rgb),pm_oklab(b.rgb),f)),mix(a.a,b.a,f));
}
//RAMP
void main(){
  vec4 c=texture(u_tex,v_st);
  vec2 pixel=layerUV(v_px)*u_layerRes;
  vec2 start=vec2(u_startX,u_startY),delta=vec2(u_endX,u_endY)-start,d=pixel-start;
  float n=dot(delta,delta),t=0.;
  if(u_rampShape>4.5) t=dot(c.rgb/max(c.a,1e-6),vec3(.2126,.7152,.0722));
  else if(n>=1e-10){
    float along=dot(d,delta)/n,across=(d.y*delta.x-d.x*delta.y)/n;
    if(u_rampShape>3.5) t=abs(along)+abs(across);
    else if(u_rampShape>2.5) t=abs(along);
    else if(u_rampShape>1.5) t=along==0.&&across==0. ? 0. : fract(atan(across,along)/6.283185307);
    else if(u_rampShape>.5) t=length(d)/sqrt(n);
    else t=along;
  }
  float aa=min(fwidth(t),.01);
  if(c.a<=0.||u_blendWithOriginal>=100.){o=c;return;}
  t+=scatter(pixel)*u_rampScatter/255.-u_offset/100.;
  if(u_repeat>1.5){t=mod(t,2.);if(t>1.)t=2.-t;}
  else if(u_repeat>.5){float r=fract(t);t=r==0.&&t>0. ? 1. : r;}
  vec4 mapped=pm_ramp(clamp(t,0.,1.),aa);
  float keep=u_blendWithOriginal/100.,a=mix(mapped.a,1.,keep)*c.a;
  o=vec4(mix(mapped.rgb,c.rgb/c.a,keep)*a,a);
}
