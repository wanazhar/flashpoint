#!/usr/bin/env python3
"""Smoke-test the stdio MCP server."""
import argparse, json, subprocess, tempfile
from pathlib import Path

def main():
    ap=argparse.ArgumentParser(); ap.add_argument('--blood', required=True, type=Path); a=ap.parse_args()
    with tempfile.TemporaryDirectory() as d:
        Path(d,'a.txt').write_text('needle\nother\nneedle\n')
        Path(d, 'café.txt').write_text('café 🍵\n')
        reqs=[
            {'jsonrpc':'2.0','id':1,'method':'initialize','params':{}},
            {'jsonrpc':'2.0','id':2,'method':'tools/list'},
            {'jsonrpc':'2.0','id':3,'method':'tools/call','params':{'name':'find_files','arguments':{'query':'a','path':d,'limit':5}}},
            {'jsonrpc':'2.0','id':4,'method':'tools/call','params':{'name':'grep','arguments':{'pattern':'needle','path':d,'limit':1,'context':1}}},
            {'jsonrpc':'2.0','id':5,'method':'tools/call','params':{'name':'grep','arguments':{'pattern':'needle','path':d,'limit':1,'context':1,'cursor':'1'}}},
        ]
        data=''.join(json.dumps(r)+'\n' for r in reqs).encode()
        p=subprocess.run([str(a.blood.resolve()),'--mcp'],input=data,capture_output=True,check=True,timeout=10)
        rows=[json.loads(x) for x in p.stdout.splitlines()]
        assert rows[0]['result']['serverInfo']['name']=='fpt'
        version = subprocess.check_output([a.blood.resolve(), "--version"], text=True).strip()
        assert version == "fpt " + rows[0]["result"]["serverInfo"]["version"]
        assert rows[1]['result']['tools'][0]['name']=='find_files'
        assert 'a.txt' in rows[2]['result']['content'][0]['text']
        assert 'a.txt:1: needle' in rows[3]['result']['content'][0]['text']
        assert rows[3]['result']['nextCursor'] == '1'
        assert 'a.txt:3: needle' in rows[4]['result']['content'][0]['text']
        request = {'jsonrpc': '2.0', 'params': {
            'name': 'grep', 'arguments': {'id': 12, 'path': d, 'pattern': 'café 🍵'}},
            'id': 'é"🍵', 'method': 'tools/call'}
        data = ''.join(json.dumps(request, ensure_ascii=escape) + '\n'
                       for escape in (True, False)).encode()
        output = subprocess.check_output([str(a.blood.resolve()), '--mcp'], input=data, timeout=10)
        rows = [json.loads(line) for line in output.splitlines()]
        assert len(rows) == 2
        for row in rows:
            assert row['id'] == request['id']
            assert row['result']['content'][0]['text'].endswith('café.txt:1: café 🍵')
    print('PASS MCP initialize, tools/list, find_files, grep')
if __name__=='__main__': main()
