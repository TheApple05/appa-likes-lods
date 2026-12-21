// Local static file test. Only starts a temporary, isolated headless process.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE)
const {pathToFileURL}=require('node:url')
const path=require('node:path')
const assert=require('node:assert/strict')
;(async()=>{
  const browser=await chromium.launch({headless:true,executablePath:process.env.CHROMIUM_BINARY,
    args:['--disable-gpu','--disable-background-networking','--disable-default-apps']})
  const problems=[]
  try{
    const p=await browser.newPage({viewport:{width:1440,height:990}})
    p.setDefaultTimeout(60000)
    p.on('pageerror',e=>problems.push(String(e)))
    p.on('requestfailed',r=>problems.push(r.url().split('/').at(-1)+' '+r.failure().errorText))
    p.on('console',m=>{if(m.type()==='error')problems.push(m.text().slice(0,140))})
    await p.route('http://**/*',r=>r.abort())
    await p.route('https://**/*',r=>r.abort())
    await p.goto(pathToFileURL(path.resolve(__dirname,'../Horizon-LOD-Evidence.html')).href,{timeout:90000})
    const save=async function(file){
      await p.evaluate(async()=>{for(const img of document.querySelectorAll('section:not([hidden]) img'))await img.decode()})
      await p.screenshot({path:path.join(process.env.APPA_LAB,'tmp','evidence-'+file+'.png'),fullPage:true,timeout:90000})
      assert.equal(await p.locator('#problem').textContent(),'')
      assert.equal(await p.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),true)
    }
    await save('desktop')
    const starting=await p.locator('#picA').getAttribute('src')
    await p.click('#flip')
    assert.equal(await p.locator('#picB').getAttribute('src'),starting)
    await p.click('#hide')
    assert.ok(!await p.locator('#choiceB').isVisible())
    assert.ok(!await p.locator('#measure').isVisible())
    await p.click('#hide')
    await p.click('#flip')
    await p.click('#native')
    await p.locator('#split').press('ArrowRight')
    assert.equal(await p.locator('#split').inputValue(),'50.1')
    assert.ok(Number(await p.evaluate(()=>document.querySelector('.stage').style.getPropertyValue('--scale')))>1)
    await p.click('#fit')
    const n=await p.locator('#scene option').count()
    let frames=0,points=0
    for(let i=0;i<n;i++){
      await p.selectOption('#scene',String(i))
      assert.ok(await p.locator('#choiceA option').count()>=3)
      frames+=await p.evaluate(async()=>{
        await Promise.all(['picA','picB'].map(k=>document.getElementById(k).decode()))
        const choice=document.getElementById('choiceA'),n=choice.options.length,start=choice.selectedIndex
        for(let j=0;j<n;j++){
          choice.selectedIndex=j;choice.dispatchEvent(new Event('change'))
          const im=document.getElementById('picA')
          await im.decode()
          if(im.naturalWidth!==2560||im.naturalHeight!==1440)throw Error(im.src+' wrong dimensions')
        }
        choice.selectedIndex=start;choice.dispatchEvent(new Event('change'))
        await document.getElementById('picA').decode()
        return n
      })
    }
    assert.match(await p.locator('#pixelCount').innerText(),/rays/)
    await save('distant')
    await p.click('#review')
    assert.equal(await p.locator('#measure').isVisible(),false)
    assert.equal(await p.locator('#choiceA').isVisible(),false)
    await save('review')
    const count=Number((await p.locator('#reviewIndex').textContent()).split(' ').pop())
    assert.ok(count>0)
    // Exercise the form and randomization without producing viewer ratings.
    for(let i=0;i<count;i++){
      await p.evaluate(async()=>{
        await Promise.all(['picA','picB'].map(k=>document.getElementById(k).decode()))
        for(const el of document.querySelectorAll('#ballot select'))el.value='unknown'
        document.getElementById('ballot').requestSubmit()
      })
    }
    assert.equal(await p.locator('#reviewResult').isVisible(),true)
    assert.equal(await p.evaluate(()=>new Set(ratings.map(r=>[r.camera,...[r.left,r.right].sort()].join('|'))).size),count)
    await p.selectOption('#scene','0')
    await p.evaluate(()=>Promise.all(['picA','picB'].map(k=>document.getElementById(k).decode())))
    await p.click('[data-mode=timeline]')
    const photos=()=>p.evaluate(()=>Promise.all([...document.querySelectorAll('#photos img')].map(im=>im.decode())))
    await photos()
    const groups=await p.locator('#trialset option').count()
    for(let index=0;index<groups;index++){
      await p.selectOption('#trialset',{index})
      await photos()
      points+=await p.evaluate(async()=>{
        let n=0
        for(const b of document.querySelectorAll('#times button:not([hidden])')){
          b.click()
          for(const im of document.querySelectorAll('#photos img')){
            await im.decode()
            if(im.naturalWidth!==2560||im.naturalHeight!==1440)throw Error('frame size '+im.src)
            n++
          }
        }
        return n
      })
    }
    await p.selectOption('#trialset',{index:0})
    await photos()
    await p.click('[data-t="45"]')
    await save('loading')
    for(const width of [736,390,320]){
      await p.setViewportSize({width,height:852})
      await p.click('[data-mode=visual]')
      await save('visual'+width)
      await p.click('[data-mode=timeline]')
      await save('loading'+width)
      await p.click('[data-mode=flight]')
      await save('flight'+width)
    }
    await p.setViewportSize({width:1440,height:990})
    await p.click('[data-mode=flight]')
    await save('flight')
    assert.deepEqual(problems,[])
    console.log('checked',n,'cameras',frames,'stills',count,'review pairs',points,'timestamps',await p.locator('#routes option').count(),'routes at 4 widths')
  }finally{
    if(problems.length)console.log(problems.slice(0,6))
    await browser.close()
  }
})().catch(err=>{console.error(err);process.exitCode=1})
