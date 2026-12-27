// What the image for testing run.sh does instead of reading the real site. The user ID says how it ends.
'use strict';
const { spawnSync } = require('node:child_process');
const { run } = require('../scrape.js');
const { site, USER } = require('./site.js');

(async () => {
  if (process.argv[2] === '--report') process.exit(spawnSync('node', ['/bca/scrape.js', ...process.argv.slice(2)], { stdio: 'inherit' }).status);
  if (process.env.BCA_USER_ID === 'KILLED') process.exit(137);
  const fake = await site();
  process.exit(await run({ user: USER, pin: process.env.BCA_PIN, inbox: '/inbox', state: '/state', url: fake.url, now: new Date('2027-01-02T18:00:00Z'), pace: 0.02 }));
})();
