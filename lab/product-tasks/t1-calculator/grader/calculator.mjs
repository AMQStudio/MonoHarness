import { createRequire } from 'node:module'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

const { chromium } = createRequire(new URL('../../../../web/package.json', import.meta.url))('@playwright/test')
const file = resolve('calculator.html')
const checks = [{ name: 'calculator.html', passed: existsSync(file), detail: file }]
if (existsSync(file)) {
  const browser = await chromium.launch()
  try {
    const page = await browser.newPage({offline:true})
    page.setDefaultTimeout(5000)
    await page.goto(pathToFileURL(file).href)
    const html = await page.evaluate(() => document.contentType === 'text/html' && !!document.querySelector('button'))
    checks.push({name:'HTML', passed:html, detail:'Expected HTML with buttons'})
    try {
      for (const name of ['7', /^[×x*]$/, '8', '=']) {
        await page.getByRole('button', { name, exact:true }).click()
      }
      await page.waitForFunction(() => /\b56\b/.test(document.body.innerText) ||
        Array.from(document.querySelectorAll('input')).some(el => el.checkVisibility() && el.value === '56'))
      checks.push({name:'multiply', passed:true, detail:'Expected visible 56'})
    } catch (error) {
      checks.push({name:'multiply', passed:false, detail:error.message})
    }
  } finally { await browser.close() }
}
console.log(JSON.stringify({passed:checks.every(check => check.passed), checks}))
