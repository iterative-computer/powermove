#version 300 es
precision highp float;
in vec2 v_st;
uniform sampler2D u_tex;
uniform float u_channel, u_count;
uniform float u_x0, u_x1, u_x2, u_x3, u_x4, u_x5, u_x6, u_x7, u_x8, u_x9, u_x10, u_x11, u_x12, u_x13, u_x14;
uniform float u_y0, u_y1, u_y2, u_y3, u_y4, u_y5, u_y6, u_y7, u_y8, u_y9, u_y10, u_y11, u_y12, u_y13, u_y14;
out vec4 o;
// One curve through `n` points with distinct In (at least 1e-6 apart): a
// monotone cubic (Fritsch-Carlson tangents, the end tangents the end
// secants), straight beyond the first and last point.
float pm_slope(float xs[15],float ys[15],int i){return (ys[i+1]-ys[i])/(xs[i+1]-xs[i]);}
float pm_tangent(float xs[15],float ys[15],int n,int i){
 if(i<=0)return pm_slope(xs,ys,0);
 if(i>=n-1)return pm_slope(xs,ys,n-2);
 float a=pm_slope(xs,ys,i-1),b=pm_slope(xs,ys,i);
 if(a*b<=0.)return 0.;
 float ha=xs[i]-xs[i-1],hb=xs[i+1]-xs[i];
 return 3.*(ha+hb)/((2.*hb+ha)/a+(hb+2.*ha)/b);
}
// Held to [lo, hi], an infinity at its nearer end, NaN at `nan` (by bits:
// fast math folds NaN compares).
float pm_held(float v,float lo,float hi,float nan){uint b=floatBitsToUint(v);if((b&0x7f800000u)!=0x7f800000u)return clamp(v,lo,hi);if((b&0x007fffffu)!=0u)return nan;return (b&0x80000000u)!=0u?lo:hi;}
float pm_curve(float xs[15],float ys[15],int n,float v){
 // One point left: the line of slope 1 through it.
 if(n<2)return ys[0]+(v-xs[0]);
 if(v<=xs[0])return ys[0]+pm_tangent(xs,ys,n,0)*(v-xs[0]);
 if(v>=xs[n-1])return ys[n-1]+pm_tangent(xs,ys,n,n-1)*(v-xs[n-1]);
 int i=0;
 for(int k=1;k<15-1;k++)if(k<n-1&&v>=xs[k])i=k;
 float h=xs[i+1]-xs[i],t=(v-xs[i])/h,t2=t*t,t3=t2*t;
 return (2.*t3-3.*t2+1.)*ys[i]+(t3-2.*t2+t)*h*pm_tangent(xs,ys,n,i)+(-2.*t3+3.*t2)*ys[i+1]+(t3-t2)*h*pm_tangent(xs,ys,n,i+1);
}
// The same curve without the arrays, for points already held, in order and
// apart, as the editor writes them. Sorting them again in every pixel took
// longer than all the rest of a grade.
bool pm_point(float x,float y){
 uint e=0x7f800000u;
 return (floatBitsToUint(x)&e)!=e&&(floatBitsToUint(y)&e)!=e&&x>=0.&&x<=1.&&y>=-1.&&y<=2.;
}
#define PM_FAR(k,x0,x1,y1) if(k<n)ok=ok&&pm_point(x1,y1)&&x1-x0>=1e-6;
bool pm_in_order(int n){
 bool ok=pm_point(u_x0,u_y0);
 PM_FAR(1,u_x0,u_x1,u_y1)PM_FAR(2,u_x1,u_x2,u_y2)PM_FAR(3,u_x2,u_x3,u_y3)PM_FAR(4,u_x3,u_x4,u_y4)PM_FAR(5,u_x4,u_x5,u_y5)PM_FAR(6,u_x5,u_x6,u_y6)PM_FAR(7,u_x6,u_x7,u_y7)PM_FAR(8,u_x7,u_x8,u_y8)PM_FAR(9,u_x8,u_x9,u_y9)PM_FAR(10,u_x9,u_x10,u_y10)PM_FAR(11,u_x10,u_x11,u_y11)PM_FAR(12,u_x11,u_x12,u_y12)PM_FAR(13,u_x12,u_x13,u_y13)PM_FAR(14,u_x13,u_x14,u_y14)
 return ok;
}
float pm_mid(vec2 p,vec2 q,vec2 r){
 float ha=q.x-p.x,hb=r.x-q.x,a=(q.y-p.y)/ha,b=(r.y-q.y)/hb;
 if(a*b<=0.)return 0.;
 return 3.*(ha+hb)/((2.*hb+ha)/a+(hb+2.*ha)/b);
}
// Walks the points until q and r are the two around v.
#define PM_NEXT(k,next) if(k<n-1&&v>=r.x){p=q;q=r;r=s;s=next;i=k;}
float pm_ordered(int n,float v){
 vec2 p=vec2(u_x0,u_y0),q=p,r=vec2(u_x1,u_y1),s=vec2(u_x2,u_y2);
 int i=0;
 PM_NEXT(1,vec2(u_x3,u_y3))PM_NEXT(2,vec2(u_x4,u_y4))PM_NEXT(3,vec2(u_x5,u_y5))PM_NEXT(4,vec2(u_x6,u_y6))PM_NEXT(5,vec2(u_x7,u_y7))PM_NEXT(6,vec2(u_x8,u_y8))PM_NEXT(7,vec2(u_x9,u_y9))PM_NEXT(8,vec2(u_x10,u_y10))PM_NEXT(9,vec2(u_x11,u_y11))PM_NEXT(10,vec2(u_x12,u_y12))PM_NEXT(11,vec2(u_x13,u_y13))PM_NEXT(12,vec2(u_x14,u_y14))PM_NEXT(13,vec2(u_x14,u_y14))
 float h=r.x-q.x,k=(r.y-q.y)/h;
 if(v<=q.x&&i==0)return q.y+k*(v-q.x);
 if(v>=r.x)return r.y+k*(v-r.x);
 float a=i==0?k:pm_mid(p,q,r),b=i==n-2?k:pm_mid(q,r,s);
 float t=(v-q.x)/h,t2=t*t,t3=t2*t;
 return (2.*t3-3.*t2+1.)*q.y+(t3-2.*t2+t)*h*a+(-2.*t3+3.*t2)*r.y+(t3-t2)*h*b;
}
void main(){
 vec4 c=texture(u_tex,v_st);if(c.a<=0.){o=c;return;}
 int n=int(pm_held(u_count,2.,15.,2.)+.5);
 int channel=int(u_channel+.5);
 vec3 x=c.rgb/c.a,y=x;
 if(pm_in_order(n)){
  if(n==2&&u_x0==0.&&u_y0==0.&&u_x1==1.&&u_y1==1.){o=c;return;}
  if(channel==0||channel==1)y.r=pm_ordered(n,x.r);
  if(channel==0||channel==2)y.g=pm_ordered(n,x.g);
  if(channel==0||channel==3)y.b=pm_ordered(n,x.b);
  vec3 graded=y*c.a;
  o=vec4(y.r==x.r?c.r:graded.r,y.g==x.g?c.g:graded.g,y.b==x.b?c.b:graded.b,c.a);
  return;
 }
 float xs[15]=float[15](u_x0,u_x1,u_x2,u_x3,u_x4,u_x5,u_x6,u_x7,u_x8,u_x9,u_x10,u_x11,u_x12,u_x13,u_x14),ys[15]=float[15](u_y0,u_y1,u_y2,u_y3,u_y4,u_y5,u_y6,u_y7,u_y8,u_y9,u_y10,u_y11,u_y12,u_y13,u_y14);
 // Points are held to the editor's range (In 0..1, Out -1..2); one that is
 // not a number waits at white, as an unused point does.
 for(int i=0;i<15;i++){float d=i==0?0.:1.;xs[i]=pm_held(xs[i],0.,1.,d);ys[i]=pm_held(ys[i],-1.,2.,d);}
 // Points are read in input order, however they were written.
 int id[15]=int[15](0,1,2,3,4,5,6,7,8,9,10,11,12,13,14);
 for(int i=1;i<15;i++){if(i>=n)break;float kx=xs[i],ky=ys[i];int ki=id[i];int j=i-1;while(j>=0&&xs[j]>kx){xs[j+1]=xs[j];ys[j+1]=ys[j];id[j+1]=id[j];j--;}xs[j+1]=kx;ys[j+1]=ky;id[j+1]=ki;}
 // Points whose In lie within 1e-6 of the one before are one point: the one
 // written last survives (an added point waiting on white changes nothing).
 int m=1;float prev=xs[0];
 for(int i=1;i<15;i++){if(i>=n)break;float kx=xs[i];
  if(kx-prev<1e-6){if(id[i]>id[m-1]){xs[m-1]=kx;ys[m-1]=ys[i];id[m-1]=id[i];}}
  else{xs[m]=kx;ys[m]=ys[i];id[m]=id[i];m++;}
  prev=kx;}
 n=m;
 if(n==2&&xs[0]==0.&&ys[0]==0.&&xs[1]==1.&&ys[1]==1.){o=c;return;}
 if(channel==0||channel==1)y.r=pm_curve(xs,ys,n,x.r);
 if(channel==0||channel==2)y.g=pm_curve(xs,ys,n,x.g);
 if(channel==0||channel==3)y.b=pm_curve(xs,ys,n,x.b);
 // A channel the curve leaves alone keeps its stored bits.
 vec3 graded=y*c.a;
 o=vec4(y.r==x.r?c.r:graded.r,y.g==x.g?c.g:graded.g,y.b==x.b?c.b:graded.b,c.a);
}
