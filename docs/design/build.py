import base64
import os
d=os.path.dirname(os.path.abspath(__file__))+'/'
fonts=''.join("@font-face{font-family:'%s';font-weight:200 900;src:url(data:font/woff2;base64,%s) format('woff2')}"%(n,base64.b64encode(open(d+'f/%s-latin-wght-normal.woff2'%f,'rb').read()).decode()) for n,f in [('Instrument Sans','instrument-sans'),('JetBrains Mono','jetbrains-mono')])
def page(extra=''):return '<!doctype html><html lang="en"><meta charset="utf-8"><title>Kea design</title><meta name="viewport" content="width=device-width"><style>'+fonts+open(d+'app.css').read()+'</style><div id="stage"></div><script>'+open(d+'app.js').read()+'\n'+extra+'</script></html>'
if __name__=='__main__':open(d+'kea-design.html','w').write(page())
