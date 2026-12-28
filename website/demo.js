"use strict";
const $ = id => document.getElementById(id);
const fmt = n => n.toLocaleString("en-US");
const tabs = [...document.querySelectorAll(".switch button")];
// Map coordinates followed by desktop and optional mobile text offsets.
const labels = [
  [
    ["Puertomingalvo",214,340,0,66,-36,90],
    ["Linares de Mora",402,208,-30,-44],
    ["Valdelinares",563,217,-30,73,-30,90],
    ["Gúdar",737,82,0,-18,-10,-20],
    ["Allepuz",846,109,0,-22],
    ["Fortanete",742,443,0,-17],
    ["Mosqueruela",403,436,0,-18,20,-18],
    ["Miravete de la Sierra",997,233,12,65,12,90]
  ],
  [
    ["Pitarque",130,287,65,10,100,55],
    ["Cantavieja",487,87,0,-37],
    ["Fortanete",463,280,0,32,0,48],
    ["Mosqueruela",798,275,-40,90,-80,120],
    ["Puertomingalvo",989,364,0,74,0,90],
    ["Penyagolosa",1077,207,0,-15]
  ]
];
let ride, track, profile;
function select(which) {
  ride = rides[which];
  tabs.forEach((tab,i) => tab.setAttribute("aria-pressed", i === which));
  const {points,peak,north,map} = ride;
  const last = points.at(-1);
  const low = Math.min(...points.map(p=>p[2]));
  const high = points[peak][2];
  $("terrain").setAttribute("href",map);
  $("compass").setAttribute("transform","rotate("+north+")");
  $("names").innerHTML = labels[which].map(([name,x,y,dx,dy,mx=dx,my=dy]) =>
    `<g><circle cx="${x}" cy="${y}" r="3.5" stroke="#fff9e8" fill="#222"/><text style="--shift:translate(${mx-dx}px,${my-dy}px)" x="${x+dx}" y="${y+dy}" text-anchor="middle">${name}</text></g>`).join("");
  track = points.map(([x,y])=>x+","+y);
  profile = points.map(([, ,h,d])=>[(d/last[3]*1000).toFixed(2),(120-(h-low)/(high-low)*110).toFixed(2)]);
  for(const id of ["casing","track"]) $(id).setAttribute("d","M"+track.join(" "));
  $("ends").innerHTML=[points[0],last].map(([x,y])=>`<circle cx="${x}" cy="${y}" r="8" fill="#21231c" stroke="#fff8e9" stroke-width="4"/>`).join("");
  $("area").setAttribute("d","M0 135L"+profile.join(" ")+"L1000 135Z");
  $("ridge").setAttribute("d","M"+profile.join(" "));
  $("scrub").max=points.length-1;
  $("length").textContent=last[3].toFixed(1)+" km";
  $("summit").textContent="↑ Peak "+fmt(high)+" m";
  $("total").textContent=fmt(last[4])+" m";
  move(peak);
}
function move(i) {
  const [x,y,h,d,gain]=ride.points[i];
  $("progress").setAttribute("d","M"+track.slice(0,i+1).join(" "));
  $("rider").setAttribute("transform",`translate(${x} ${y})`);
  $("handle").style.left=profile[i][0]/10+"%";
  $("handle").style.setProperty("--alt",profile[i][1]/135*100+"%");
  $("climbed").setAttribute("d","M0 135L"+profile.slice(0,i+1).join(" ")+"L"+profile[i][0]+" 135Z");
  $("distance").textContent=d.toFixed(1)+" km";
  $("altitude").textContent=fmt(h)+" m";
  $("gain").textContent=fmt(gain)+" m";
  $("scrub").value=i;
  $("scrub").setAttribute("aria-valuetext",`${d.toFixed(1)} km, elevation ${h} metres, ${gain} metres climbed`);
}
tabs.forEach((tab,i)=>tab.addEventListener("click",()=>select(i)));
$("scrub").addEventListener("input",e=>move(Number(e.target.value)));
$("summit").addEventListener("click",()=>move(ride.peak));
$("map").addEventListener("click",e=>{
  const r=$("map").getBoundingClientRect();
  const x=(e.clientX-r.left)*1200/r.width,y=(e.clientY-r.top)*520/r.height;
  let best=Infinity,index=0;
  ride.points.forEach(([a,b],i)=>{
    const dist=(x-a)**2+(y-b)**2;
    if(dist<best){best=dist;index=i}
  });
  move(index);
});
select(0);
$("explorer").hidden=false;
document.querySelectorAll(".command").forEach(box=>{
  const code=box.querySelector("code");
  const button=document.createElement("button");
  const icon='<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="8" y="8" width="12" height="13" rx="1"/><path d="M5 16H3V3h12v2"/></svg>';
  button.innerHTML=icon;
  button.setAttribute("aria-label","Copy "+code.textContent);
  button.onclick=async()=>{
    try{
      await navigator.clipboard.writeText(code.textContent);
      button.textContent="✓";
      document.querySelector(".sr").textContent="Copied "+code.textContent;
    }catch{
      window.getSelection().selectAllChildren(code);
      document.querySelector(".sr").textContent="Selected for manual copying";
    }
    setTimeout(()=>{button.innerHTML=icon},1600);
  };
  box.append(button);
});
