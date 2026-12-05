"""Normalize the MIME message received by a loopback relay for reference replay."""
from email import policy
from email.parser import BytesParser
from pathlib import Path
import json
import os
import socketserver
import subprocess
import sys
import tempfile
import threading


def receive(stream):
    envelope = []
    message = []
    stream.wfile.write(b'220 localhost SMTP\r\n')
    while line := stream.rfile.readline():
        command, _, value = line.rstrip(b'\r\n').partition(b' ')
        command = command.upper()
        if command == b'DATA':
            stream.wfile.write(b'354 ready\r\n')
            while (line := stream.rfile.readline()) not in (b'.\r\n', b''):
                message.append(line[1:] if line.startswith(b'..') else line)
        elif command in (b'MAIL', b'RCPT'):
            envelope.append(value.split(b'<', 1)[1].split(b'>', 1)[0].decode())
        elif command == b'QUIT':
            stream.wfile.write(b'221 bye\r\n')
            break
        stream.wfile.write(b'250 localhost\r\n')
    return envelope, b''.join(message)


class Relay(socketserver.StreamRequestHandler):
    def handle(self):
        self.server.capture = receive(self)


def main():
    mode = sys.argv[1]
    executable = os.environ['SMTP_TARGET']
    command = [executable] + (['calibre-smtp'] if Path(executable).stem == 'calibre-cli' else [])
    with tempfile.TemporaryDirectory() as tmp, socketserver.TCPServer(('127.0.0.1', 0), Relay) as relay:
        thread = threading.Thread(target=relay.handle_request, daemon=True)
        thread.start()
        command += ['--relay', '127.0.0.1', '--port', str(relay.server_address[1]), '-e', 'NONE']
        data = None
        if mode == 'filter':
            data = b'From: sender@example.test\r\nTo: reader@example.test\r\nCc: other@example.test\r\nSubject: Sample\r\n\r\nHi reader.\r\n'
        else:
            if mode == 'attachment':
                book = Path(tmp) / 'sample.epub'
                book.write_bytes(b'EPUB fixture bytes\x00')
                command += ['-a', str(book)]
            command += ['-s', 'Sample', 'sender@example.test', 'reader@example.test', 'Hi reader.']
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(Path(tmp) / 'cfg'), CALIBRE_CACHE_DIRECTORY=str(Path(tmp) / 'cache'))
        subprocess.run(command, input=data, env=env, timeout=30, check=True)
        thread.join(timeout=5)
        envelope, raw = relay.capture
        message = BytesParser(policy=policy.default).parsebytes(raw)
        body = message.get_body(preferencelist=('plain',)) or message
        files = [(part.get_filename(), part.get_content_type(), part.get_payload(decode=True).hex())
                 for part in message.iter_attachments()]
        print(json.dumps(dict(envelope=envelope, subject=str(message['Subject']),
                              body=body.get_content().strip(), files=files), sort_keys=True))


if __name__ == '__main__':
    main()
