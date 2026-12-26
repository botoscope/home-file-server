// Asks for an mDNS name the way Android phones do and prints who answers:
// a "one-shot" query from a random port, whose answer must come straight
// back to that port (RFC 6762, 6.7).
//
//   node tests/mdns-query.mjs [name.local] [interface-ip]
//
// The interface defaults to 127.0.0.1: a socket on the loopback address
// raises no Windows Firewall question, and the server joins the multicast
// group there too. Pass the LAN address to test over the real network.
// The ordinary way (a query from port 5353, as Windows, macOS and Linux ask)
// is checked with `Resolve-DnsName name.local`.
// Exit code 0 when the query was answered.

import dgram from 'node:dgram';

const name = (process.argv[2] || 'f.local').replace(/\.$/, '');
const GROUP = '224.0.0.251';
const PORT = 5353;

function localAddress() {
  return process.argv[3] || '127.0.0.1';
}

function query(id, unicastResponse) {
  const parts = name.split('.');
  const labels = Buffer.concat(parts.map((p) => Buffer.concat([Buffer.from([Buffer.byteLength(p)]), Buffer.from(p)])));
  const head = Buffer.from([id >> 8, id & 255, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
  // type A, class IN; the top bit of the class asks for a unicast answer
  const tail = Buffer.from([0, 0, 1, unicastResponse ? 0x80 : 0, 1]);
  return Buffer.concat([head, labels, tail]);
}

// Reads the A records of a DNS message (enough of a parser for this test).
function addresses(message) {
  const found = [];
  let offset = 12;
  const skipName = () => {
    while (offset < message.length) {
      const len = message[offset];
      if (len === 0) { offset += 1; return; }
      if ((len & 0xc0) === 0xc0) { offset += 2; return; }
      offset += len + 1;
    }
  };
  const questions = message.readUInt16BE(4);
  const records = message.readUInt16BE(6) + message.readUInt16BE(8) + message.readUInt16BE(10);
  for (let i = 0; i < questions; i++) { skipName(); offset += 4; }
  for (let i = 0; i < records && offset < message.length; i++) {
    skipName();
    const type = message.readUInt16BE(offset);
    const length = message.readUInt16BE(offset + 8);
    if (type === 1 && length === 4) found.push(Array.from(message.subarray(offset + 10, offset + 14)).join('.'));
    offset += 10 + length;
  }
  return found;
}

const own = localAddress();
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function oneShot() {
  const socket = dgram.createSocket({ type: 'udp4' });
  const answers = [];
  socket.on('message', (message, from) => {
    if (message.readUInt16BE(0) !== 0x4242 && !(message[2] & 0x80)) return;
    const list = addresses(message);
    if (list.length) answers.push(`${list.join(',')} from ${from.address}:${from.port}`);
  });
  await new Promise((resolve) => socket.bind(0, own, resolve));
  socket.setMulticastInterface(own);
  for (let i = 0; i < 3 && !answers.length; i++) {
    socket.send(query(0x4242, false), PORT, GROUP);
    await wait(700);
  }
  const port = socket.address().port;
  socket.close();
  return { port, answers };
}

const a = await oneShot();
console.log(`one-shot query for ${name} from ${own}:${a.port} ->`, a.answers.length ? a.answers[0] : 'NO ANSWER');
process.exit(a.answers.length ? 0 : 1);
