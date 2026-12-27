// An invented copy of the site: a login, two menus, a form and a statement. Nothing in it is from a real account.
'use strict';
const http = require('node:http');

const USER = 'INVENTED1';
const PIN = '482913';

const ROWS = `
  <tr><td>PEND</td><td>QR PAYMENT<br>SHOP ONE<br>7,000.00</td><td>DB</td></tr>
  <tr><td>31/12</td><td>TRSF E-BANKING CR<br>3112/ABCDE/WS00001<br>MONTHLY &amp; BONUS<br>1,250,000.50</td><td>CR</td></tr>
  <tr><td>02/01</td><td>QR PAYMENT<br>COFFEE<br>15,000.00<td>DB
  <tr><td>02/01</td><td>QR PAYMENT<br>COFFEE<br>15,000.00<td>DB
  <tr><td>03/01</td><td>ADMIN FEE</td><td>500.00</td><td>DB</td></tr>`;

const statement = (rows = ROWS, closing = '1,312,500.50') => `<table><tr><td>
  <table><tr><td colspan="2"><b>MUTASI REKENING</b></td></tr><tr><td>PERIODE</td><td>28/12/2026 - 03/01/2027</td></tr></table>
  <table><tr><td>TGL.</td><td>KETERANGAN</td><td></td></tr>${rows}</table>
  <table><tr><td>SALDO AWAL</td><td>:</td><td>Rp. 100,000.00</td></tr><tr><td>SALDO AKHIR</td><td>:</td><td>${closing}</td></tr></table>
</td></tr></table>`;

const options = (count) => Array.from({ length: count }, (_, i) => `<option value="${String(i + 1).padStart(2, '0')}">${i + 1}</option>`).join('');
const menu = '<a href="/logout">[ LOGOUT ]</a>';

/** `visits` is what was asked for. */
async function site({ page = statement(), form = true } = {}) {
  const visits = [];
  const server = http.createServer((request, response) => {
    let body = '';
    request.on('data', (part) => (body += part));
    request.on('end', () => {
      const sent = new URLSearchParams(body);
      visits.push({ path: request.url, sent });
      const isRight = sent.get('user') === USER && sent.get('pin') === PIN;
      const signedIn = (request.headers.cookie || '').includes('sid=INVENTED');
      const url = new URL(request.url, 'http://fake.test');
      const route = url.pathname === '/authentication.do' && url.searchParams.get('value(actions)') === 'logout'
        ? '/logout'
        : /^\/(?:menu|accountstmt)\.do$/.test(url.pathname)
          ? `${url.pathname}?value(actions)=${url.searchParams.get('value(actions)')}`
          : request.url;
      const loginPage = '<form method="post" action="/login"><input id="txt_user_id" name="user"><input id="txt_pswd" name="pin" type="password"><input type="submit" value="LOGIN"></form>';
      const formPage = form
        ? `<form name="iBankForm" method="POST">
            <input type="hidden" name="value(r1)" value="1">
            <select name="value(D1)"><option value="0">account</option></select>
            <select name="value(startDt)">${options(31)}</select><select name="value(startMt)">${options(12)}</select>
            <select name="value(startYr)"><option value="2027" selected>2027</option></select>
            <!--<select name="thn1"><option value="1999">1999</option></select>-->
            <select name="value(endDt)">${options(31)}</select><select name="value(endMt)">${options(12)}</select>
            <select name="value(endYr)"><option value="2027" selected>2027</option></select>
            <input type="submit" value="Lihat Mutasi Rekening"></form>`
        : '<p>No dates here</p>';
      const pages = {
        '/login.jsp': loginPage,
        '/login': isRight ? `${menu}<a href="/accounts">Informasi Rekening</a>` : `<script>alert('User ID ${sent.get('user')} / PIN salah 123')</script>`,
        '/accounts': `${menu}<a href="/form">Mutasi Rekening</a>`,
        '/form': `${menu}<form method="post" action="/statement">${
          form ? `<select name="value(startDt)">${options(31)}</select><select name="value(startMt)">${options(12)}</select>
            <select name="value(endDt)">${options(31)}</select><select name="value(endMt)">${options(12)}</select>` : ''
        }<input type="submit" value="Lihat Mutasi Rekening"></form>`,
        '/statement': `${menu}${page}`,
        '/logout': 'Bye',
        '/menu.do?value(actions)=acctinfo': signedIn ? `${menu}<b>Informasi Rekening</b>` : loginPage,
        '/accountstmt.do?value(actions)=acct_stmt': signedIn ? `${menu}${formPage}` : loginPage,
        '/accountstmt.do?value(actions)=acctstmtview': signedIn ? `${menu}${page}` : loginPage,
      };
      const headers = { 'content-type': 'text/html' };
      if (route === '/login' && isRight) headers['set-cookie'] = 'sid=INVENTED; Path=/; HttpOnly';
      response.writeHead(pages[route] ? 200 : 404, headers);
      response.end(pages[route]);
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return { url: `http://127.0.0.1:${server.address().port}/login.jsp`, visits, close: () => server.close() };
}

module.exports = { site, statement, ROWS, USER, PIN };
