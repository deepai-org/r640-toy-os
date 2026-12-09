// SPDX-License-Identifier: GPL-2.0-only
const http = require('node:http');
const fs = require('node:fs');

const body = fs.readFileSync('/www/hello.txt');
http.createServer((request, response) => {
  const found = request.url === '/hello.txt' && request.method === 'GET';
  const payload = found ? body : Buffer.from('Not found\n');
  response.writeHead(found ? 200 : 404, {
    'Content-Type': 'text/plain',
    'Content-Length': payload.length,
    'Connection': 'close',
    'X-Node-Version': process.version,
  });
  response.end(payload);
}).listen(8080, '0.0.0.0');
