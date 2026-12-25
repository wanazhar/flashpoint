#!/usr/bin/env python3
"""Smoke-test the stdio MCP server."""
import argparse, json, subprocess, tempfile
from pathlib import Path

def main():
    ap=argparse.ArgumentParser(); ap.add_argument('--blood', required=True, type=Path); a=ap.parse_args()
    with tempfile.TemporaryDirectory() as d:
        Path(d,'a.txt').write_text('needle\n')
        reqs=[
            {'jsonrpc':'2.0','id':1,'method':'initialize','params':{}},
            {'jsonrpc':'2.0','id':2,'method':'tools/list'},
            {'jsonrpc':'2.0','id':3,'method':'tools/call','params':{'name':'find_files','arguments':{'query':'a','path':d,'limit':5}}},
            {'jsonrpc':'2.0','id':4,'method':'tools/call','params':{'name':'grep','arguments':{'pattern':'needle','path':d,'limit':5}}},
        ]
        data=''.join(json.dumps(r)+'\n' for r in reqs).encode()
        p=subprocess.run([str(a.blood.resolve()),'--mcp'],input=data,capture_output=True,check=True,timeout=10)
        rows=[json.loads(x) for x in p.stdout.splitlines()]
        assert rows[0]['result']['serverInfo']['name']=='fpt'
        assert rows[1]['result']['tools'][0]['name']=='find_files'
        assert 'a.txt' in rows[2]['result']['content'][0]['text']
        assert 'a.txt:1: needle' in rows[3]['result']['content'][0]['text']
    print('PASS MCP initialize, tools/list, find_files, grep')
if __name__=='__main__': main()
