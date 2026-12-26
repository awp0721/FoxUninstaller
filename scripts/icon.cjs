// Optional asset tool. The prebuilt .ico is checked in so Cargo needs no Node.js.
const fs = require("node:fs");
const sharp = require("sharp");

async function render() {
    const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
    const frames = await Promise.all(sizes.map(n =>
        sharp("assets/fox.svg", {density: 288}).resize(n, n).png().toBuffer()
    ));
    const header = Buffer.alloc(6 + sizes.length * 16);
    header.writeUInt16LE(1, 2);
    header.writeUInt16LE(sizes.length, 4);
    let offset = header.length;
    frames.forEach((frame, i) => {
        const start = 6 + i * 16;
        header[start] = header[start + 1] = sizes[i] % 256;
        header.writeUInt16LE(1, start + 4);
        header.writeUInt16LE(32, start + 6);
        header.writeUInt32LE(frame.length, start + 8);
        header.writeUInt32LE(offset, start + 12);
        offset += frame.length;
    });
    fs.writeFileSync("assets/fox.ico", Buffer.concat([header, ...frames]));
}
render().catch(err => { console.error(err); process.exitCode = 1; });
