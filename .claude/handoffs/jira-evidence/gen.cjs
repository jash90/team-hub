const fs=require('fs');let seed=20261129;const r=()=>(seed=(seed*1664525+1013904223)>>>0)/4294967296;const n=k=>Math.floor(r()*k);const pick=a=>a[n(a.length)];
let w=0;const word=()=>'zq'+(w++).toString(36)+'x';
const inl=d=>{const k=n(16);if(d<=0||k<6)return word();const s=()=>inl(d-1);
 return [()=>`**${s()}**`,()=>`_${s()}_`,()=>`~~${s()}~~`,()=>'`'+word()+'`',()=>`[${s()}](https://e.com/${n(99)})`,()=>`![${word()}](https://e.com/i.png)`,()=>`<b>${word()}</b>`,()=>`${word()} @anna ${word()}`,()=>`${word()}\\\n${word()}`,()=>`${word()} \\* ${word()} &amp; ${word()}`][k-6]()};
const line=()=>Array.from({length:1+n(3)},()=>inl(2)).join(' ');
const ind=(t,f,p)=>t.split('\n').map((l,i)=>(i?p:f)+l).join('\n');
const block=d=>{const k=n(d>0?14:6);
 if(k<3)return line();
 if(k===3)return '#'.repeat(1+n(6))+' '+line().replace(/\\\n/g,' ');
 if(k===4)return '```'+pick(['','rust','js'])+'\n'+word()+'\n'+pick(['','\n'])+word()+'\n```';
 if(k===5)return pick(['---',line(),'| '+word()+' | '+word()+' |\n|---|:-:|\n| '+inl(1).replace(/\\\n|\|/g,' ')+' | '+pick(['',word()])+' |']);
 const body=()=>Array.from({length:1+n(3)},()=>block(d-1)).join('\n\n');
 if(k<8){const loose=n(2)?'\n':'\n\n';return Array.from({length:1+n(3)},()=>ind(body(),'- ','  ')).join(loose)}
 if(k<10){const st=1+n(12);return Array.from({length:1+n(3)},(_,i)=>{const m=(st+i)+'. ';return ind(body(),m,' '.repeat(m.length))}).join('\n')}
 if(k<11)return Array.from({length:1+n(3)},()=>ind(n(2)?line():body(),'- ['+pick([' ','x'])+'] ','  ')).join('\n');
 if(k<12)return ind(body(),'> ','> ');
 if(k<13)return ind(`**${pick(['Info','Note','Warning','Success','Error','Tip'])}**\n\n`+body(),'> ','> ');
 return body()};
const out=[];for(let i=0;i<20000;i++)out.push(Array.from({length:1+n(4)},()=>block(1+n(4))).join('\n\n'));
fs.writeFileSync(process.argv[2],JSON.stringify(out));
