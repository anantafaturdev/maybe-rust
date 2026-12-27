// What the image for testing run.sh does instead of reading the real site. The user ID says how it ends.
'use strict';
const { spawn } = require('node:child_process');
const { site, statement, ROWS, USER, PIN } = require('./site.js');

function run(args) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, args, { stdio: 'inherit', env: process.env });
    child.on('close', (code) => resolve(code ?? 1));
    child.on('error', () => resolve(1));
  });
}

(async () => {
  if (process.argv[2] === '--report') {
    process.exit(await run(['/bca/entry.cjs', ...process.argv.slice(2)]));
  }
  const marker = process.env.BCA_USER_ID;
  if (marker === 'KILLED') process.exit(137);
  const fake = await site(marker === 'BADSUM' ? { page: statement(ROWS, '1,312,500.51') } : {});
  process.env.BCA_USER_ID = USER;
  process.env.BCA_URL = fake.url;
  process.env.BCA_BASE = new URL(fake.url).origin;
  process.env.BCA_NOW = '2027-01-02T18:00:00Z';
  const code = await run(['/bca/entry.cjs']);
  const shouldLogout = marker === 'BADSUM' || (marker === 'INVENTED1' && process.env.BCA_PIN === PIN);
  const loggedOut = fake.visits.some(({ path }) => path === '/authentication.do?value(actions)=logout');
  fake.close();
  if (shouldLogout && !loggedOut) {
    console.error('the reader did not log out');
    process.exit(1);
  }
  process.exit(code);
})();
