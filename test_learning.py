import json, os, subprocess, tempfile, unittest, concurrent.futures
from pathlib import Path
ROOT=Path(__file__).resolve().parent
class Trial(unittest.TestCase):
 def setUp(self):
  self.home=Path(tempfile.mkdtemp(dir=ROOT/'target'))
  self.rec=dict(task='one',topic='cache',problem='stale quartz match',lesson='Read the changed document before reuse.',evidence='fixture:stale',outcome='fixed')
 def call(self,op,data,ok=True,project='lab'):
  p=subprocess.run(['python3','-IB','oi.py','--home',str(self.home),'--project',project,op],cwd=ROOT,input=json.dumps(data),text=True,capture_output=True,timeout=10)
  self.assertEqual(p.returncode==0,ok,p.stderr);return json.loads(p.stdout)
 def test_loop(self):
  r=self.call('record',self.rec);q=dict(query='quartz',task='two');self.assertEqual(self.call('recall',q)['matches'],[])
  self.call('approve',dict(task='one',digest='0'*64,review='wrong record'),False)
  self.call('approve',dict(task='one',digest=r['digest'],review='reviewed the regression'))
  self.assertFalse(self.call('recall',q,project='other')['matches']);self.assertFalse(self.call('recall',dict(q,task='one'))['matches'])
  out=self.call('recall',q);self.assertEqual(out['matches'][0]['task'],'one');self.assertTrue(out['matches'][0]['line'])
  self.assertEqual(self.call('diagnose',q)['matches'][0]['digest'],r['digest'])
  self.assertEqual(self.call('skills',{})['candidates'],[])
  for t in ['two','three']:
   args=dict(task=t,source='one',helped=True,evidence='fixture:'+t)
   self.call('feedback',args);self.call('feedback',args,False)
  self.assertEqual(self.call('progress',{})['helped'],2);self.assertEqual(len(self.call('skills',{})['candidates']),1)
  self.call('retire',dict(task='one',reason='obsolete'));self.assertFalse(self.call('recall',q)['matches']);self.assertFalse(self.call('skills',{})['candidates']);self.call('feedback',dict(args,task='four'),False)
 def test_bad(self):
  for x in [dict(task='../x'),dict(task=''),dict(lesson='x\n!'),dict(outcome='verified'),dict(extra='data'),dict(lesson='a'*5000)]: self.call('record',dict(self.rec,**x),False)
  self.call('record',self.rec);self.call('record',self.rec,False)
  self.call('feedback',dict(task='two',source='one',helped=True,evidence='test'),False)
  self.call('recall',dict(task='two',query='test|canonical=note'),False)
 def test_unresolved(self):
  r=self.call('record',dict(self.rec,outcome='failed'));self.call('approve',dict(task='one',digest=r['digest'],review='test'),False)
 def test_race(self):
  self.call('progress',{})
  with concurrent.futures.ThreadPoolExecutor(4) as pool:
   def attempt(_):
    p=subprocess.run(['python3','-IB','oi.py','--home',str(self.home),'--project','lab','record'],cwd=ROOT,input=json.dumps(self.rec),text=True,capture_output=True,timeout=10);return p.returncode
   self.assertEqual(list(pool.map(attempt,range(4))).count(0),1)
 def test_link(self):
  target=self.home/'decoy';target.write_text('unchanged');(self.home/'learning.sqlite').symlink_to(target);self.call('record',self.rec,False);self.assertEqual(target.read_text(),'unchanged')
 def test_retirement_and_votes(self):
  r=self.call('record',self.rec);approve=dict(task='one',digest=r['digest'],review='test')
  self.call('approve',approve);self.call('approve',approve,False)
  for task in ['two','three']:
   self.call('feedback',dict(task=task,source='one',helped=True,evidence='same'))
  self.assertFalse(self.call('skills',{})['candidates'])
  self.call('feedback',dict(task='four',source='one',helped=False,evidence='different'))
  self.assertFalse(self.call('skills',{})['candidates'])
  self.assertEqual(len(self.call('history',{'task':'one'})['events']),5)
  self.call('retire',dict(task='one',reason='test'));self.call('approve',approve,False)
 def test_storage_permissions(self):
  self.home.chmod(0o755);self.call('progress',{},False)
  self.home.chmod(0o700);self.call('progress',{})
  self.assertEqual((self.home/'learning.sqlite').stat().st_mode & 0o777,0o600)
  os.link(self.home/'learning.sqlite',self.home/'second');self.call('progress',{},False)
 def test_privacy(self):
  self.call('record',dict(self.rec,lesson='password=synthetic'),False)
  self.call('record',dict(self.rec,topic='test; echo bad'),False)
  self.assertEqual(self.call('progress',{})['recorded'],0)
 def test_duplicate_keys(self):
  res=subprocess.run(['python3','-IB','oi.py','--home',str(self.home),'--project','demo','history'],cwd=ROOT,input='{"task":"a","task":"b"}',text=True,capture_output=True,timeout=10)
  self.assertEqual(res.returncode,1);self.assertFalse(json.loads(res.stdout)['accepted'])
if __name__=='__main__':unittest.main()
