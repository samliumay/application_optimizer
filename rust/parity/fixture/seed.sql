-- Fake jobs and runs for the parity fixture. Run once after the schema exists; the database file is
-- then copied to both servers, so "now" is the same for both.
INSERT INTO jobs (external_id, company, ats, title, location, region, url, description, score, track, tier,
                  cv_path, reasons_json, status, notes, created_at, updated_at, applied_at, human_reason, human_detail, interview_at)
VALUES
 ('linkedin:4100000001', 'Fixture Security', 'linkedin', 'Security Engineer', 'İstanbul, Türkiye', 'TR',
  'https://www.linkedin.com/jobs/view/4100000001/', '[Easy Apply] Rust detection engineering, SIEM, EDR.', 88, 'cyber', 'general',
  '{ROOT}/data/cvs/Fixture_CV.pdf', '["Track CYBER: siem, edr", "+18 Turkey (Ankara/Istanbul)"]', 'new', '',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-2 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-1 days'), '', '', '', ''),
 ('greenhouse:fixture:1', 'Wanted Co', 'greenhouse', 'Backend Engineer (Rust)', 'Berlin, Germany', 'EU',
  'https://boards.greenhouse.io/wanted/jobs/1', 'Rust, PostgreSQL, distributed systems.', 71, 'software', 'global',
  '', '["Track SOFTWARE: rust"]', 'shortlisted', 'looks good',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-3 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-3 days'), '', '', '', ''),
 ('nato:/jobs/detail/fixture-1', 'NATO (NATO)', 'nato_unjobnet', 'Cyber Security Engineer [NATO G15]', 'Mons, Belgium', 'NATO',
  'https://www.unjobnet.org/jobs/detail/fixture-1', 'NATO official vacancy (Mons, Belgium). Grade: NATO G15. Closing: 05 Jan 2099. Staff / Project post.', 64, 'cyber', 'nato',
  '', '[]', 'new', '', strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-5 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-5 days'), '', '', '', ''),
 ('kariyer:1234567', 'Gizli Firma', 'kariyer', 'Yazılım Mühendisi', 'Ankara, Turkey', 'TR',
  'https://www.kariyer.net/is-ilani/gizli-yazilim-muhendisi-1234567', 'Kariyer.net listing.', 58, 'software', 'general',
  '', '[]', 'skipped', 'Skipped: the site showed a CAPTCHA.', strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-6 days'),
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-6 days'), '', 'paused_captcha', 'the site showed a CAPTCHA', ''),
 ('lever:fixture:old', 'Quiet Ltd', 'lever', 'Platform Engineer', 'Remote', 'Global',
  'https://jobs.lever.co/quiet/1', 'Kubernetes, Terraform.', 66, 'devsecops', 'global', '', '[]', 'applied', '',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-40 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-30 days'),
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-30 days'), '', '', ''),
 ('ashby:fixture:int', 'Interview Inc', 'ashby', 'AI Security Engineer', 'London, United Kingdom', 'EU',
  'https://jobs.ashbyhq.com/interview/1', 'LLM evaluation and AI security.', 90, 'ai', 'global', '', '[]', 'interview', '',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-20 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-2 days'),
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-15 days'), '', '', strftime('%Y-%m-%dT10:00','now','+3 days')),
 ('manual:1', 'Avoid Corp', 'manual', 'Sales Engineer', 'Ankara, Turkey', 'TR', '', '', 30, 'software', 'general', '', '[]', 'new', '',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-1 days'), strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-1 days'), '', '', '', '');

INSERT INTO automation_runs (job_id, portal, mode, engine, status, cv_used, started_at, finished_at, steps_json,
                             filled_fields_json, screenshots_json, question_needed, human_answer, confirmation_text,
                             error_message, raw_output)
VALUES
 (1, 'linkedin', 'draft_and_pause', 'playwright_mcp', 'paused_question', '{ROOT}/data/cvs/Fixture_CV.pdf',
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-1 hours'), '', '["Opened the job", "Filled contact info"]', '{"email": "deniz@giga-fixture.invalid"}',
  '[]', 'Expected salary (TRY)?', '', '', '', 'worker output'),
 (5, 'lever', 'auto_submit', 'playwright_mcp', 'applied', '', strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-30 days'),
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-30 days'), '["Submitted"]', '{}', '[]', '', '', 'Thanks for applying', '', ''),
 (2, 'greenhouse', 'auto_submit', 'playwright_mcp', 'failed', '', strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-2 hours'),
  strftime('%Y-%m-%dT%H:%M:%S+00:00','now','-2 hours'), '[]', '{}', '[]', '', '', '', 'The browser worker exited (code 1).', 'raw');
