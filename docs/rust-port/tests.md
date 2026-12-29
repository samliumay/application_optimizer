# Tests: what each Python test pins, and where it goes in Rust

The Python suite (`python3 -m unittest discover tests`, 213 tests) is the specification. Each package
ports the tests of its crate as Rust tests (same names in snake_case, with a doc comment naming the
Python test). Where a Python test patches a function, the Rust test uses the seam listed in
architecture.md ("Test seams"). The golden files in `rust/parity/golden/` cover the pure functions
with many more inputs than the Python tests.

Already ported and passing in the scaffold: `TestGuardHook` (giga-engine guard), the loopback / Host /
Origin rules of `TestOnlyThisComputerMayUseTheServer` and `TestServerSecurity`, the desktop secret
rules of `TestGuardedServer` (giga-server auth), static files, the route table, `child_env` (moved).

## `tests/test_auto_applier.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestLiveDbAndConfig` | 3: `live_db_has_harvested_jobs_and_automation_runs_table`, `all_profile_cvs_exist_on_disk`, `companies_and_qa_bank_config_valid` | Reads the owner's live data/ and config/ (not portable). **Not ported**; the parity harness covers the same routes on a fixture. | - | - |
| `TestPlaybooksAndSafetyContract` | 4: `detect_portal_all_portals`, `build_apply_prompt_safety_and_modes`, `build_apply_prompt_includes_human_answer`, `build_discover_prompt_kariyer_and_linkedin` | Portal detection; the apply and discover prompts contain the safety contract, modes, human answer | WP2 | giga-jobs playbooks (+ golden/prompts.json) |
| `TestParseTaggedJson` | 5: `clean_tagged_json`, `markdown_fenced_json_inside_tags`, `noisy_stdout_before_and_after_tags_uses_last_block`, `fallback_fenced_and_raw_json_without_tags`, `empty_or_unparseable_returns_none` | Worker answer parsing: tags, fences, noisy output, last block wins | WP4 | giga-autopilot worker_output (+ golden/parse_tagged_json.json) |
| `TestAutoApplyManagerFlows` | 8: `claude_cli_command_security_boundaries`, `apply_single_applied_updates_run_job_and_daily_count`, `apply_single_paused_captcha_does_not_mark_job_applied`, `apply_single_paused_review_stores_screenshots`, `apply_paused_question_then_resume_saves_to_qa_and_succeeds`, `start_queue_enforces_max_per_day_cap`, `start_queue_auto_stops_on_paused_login_and_paused_captcha`, `discover_portal_sync_kariyer_scores_and_inserts` | Claude worker flags; single runs (applied, captcha, review, question → resume saves to Q&A); queue cap and gates; Kariyer discovery scoring | WP4 | giga-autopilot tests/flows.rs |
| `TestHttpServerSmokeAndSecurity` | 7: `index_html_served`, `api_meta`, `api_auto_status`, `api_auto_runs`, `api_cv_view_master_cv`, `api_cv_view_confinement`, `api_auto_screenshot_traversal_blocked` | Page, meta, status, runs, CV view confinement, screenshot traversal | WP5 | giga-server tests/routes.rs + parity |
| `TestCliSmoke` | 3: `cli_preflight_exit_zero`, `cli_runs_exit_zero`, `cli_top_exit_zero` | `preflight`, `runs`, `top` exit 0 | WP5 | giga-cli tests/cli.rs |

## `tests/test_autopilot.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestSiteProfiles` | 4: `check_lists_changes_and_fill_sends_only_the_approved_ones`, `a_worker_that_dies_never_counts_as_saved`, `a_login_page_keeps_the_previous_list`, `unknown_site_and_empty_selection_are_refused` | Profile check lists changes, fill sends only approved ones, a dead worker never counts as saved, login keeps the old list, refusals | WP4 | giga-autopilot tests/site_profiles.rs |
| `TestTranscript` | 1: `the_transcript_is_offered_only_when_there_is_one` | The transcript is offered only when there is one | WP4 | giga-autopilot |
| `TestCareerPages` | 10: `every_job_on_the_page_is_applied_to_whatever_the_score_or_company_limit`, `without_apply_to_all_the_usual_limits_hold`, `a_job_already_handled_is_not_put_back`, `positions_without_their_own_page_stay_separate`, `a_busy_browser_saves_the_page_for_the_next_round`, `a_robot_test_on_one_company_site_does_not_block_another`, `a_source_filter_does_not_hide_career_pages`, `a_page_hit_by_the_usage_limit_is_read_in_the_next_round`, `a_page_address_keeps_its_fragment`, `login_is_reported_and_private_addresses_are_refused` | Apply-to-all pages bypass score and company limits; normal pages do not; handled jobs stay handled; positions without their own page stay separate; busy browser defers; robot test on one company site does not block another; source filters do not hide pages; limit re-reads next round; fragment kept; login reported; private addresses refused | WP4 (+WP2 for clean_page_url) | giga-autopilot tests/career_pages.rs |
| `TestFreshCv` | 1: `an_updated_cv_gets_a_new_name_and_must_be_uploaded` | An updated CV gets a new file name (mtime) and must be uploaded | WP4 | giga-autopilot |
| `TestAutopilot` | 23: `harvests_then_applies_and_passes_over_jobs_that_need_the_user`, `everything_that_needs_the_user_is_skipped_with_a_reason`, `review_mode_started_by_the_user_still_waits`, `login_wall_blocks_that_portal_only`, `login_on_an_employer_site_does_not_block_linkedin`, `switches_platform_after_three_already_applied`, `closed_jobs_switch_to_kariyer_with_its_own_score`, `job_level_failures_do_not_stop_the_round`, `job_is_kept_when_linkedin_itself_is_logged_out`, `switches_platform_when_nothing_can_be_sent`, `easy_apply_first_and_tag_survives_public_search`, `browser_searches_cover_linkedin_and_take_turns_on_kariyer`, `focus_changed_during_a_round_starts_a_new_search`, `daily_limit_and_wait_until_tomorrow`, `stops_round_after_three_failures_in_a_row`, `turkey_focus`, `hidden_employers_are_not_one_company`, `company_limit_and_duplicate_listing`, `answer_given_while_busy_is_queued_and_used`, `answer_while_waiting_does_not_start_a_new_round`, `turning_off_is_remembered_and_closing_the_app_is_not`, `off_and_on_again_during_a_job_keeps_one_loop`, `bad_settings_are_refused` | The whole round: harvest then apply, skip what needs the user with a reason, review mode waits, login walls block one portal, employer-site logins do not block LinkedIn, switching platforms after dead ends, Kariyer's own score, job-level failures do not stop the round, Easy Apply first + tag survives public search, browser searches (LinkedIn all, Kariyer in turn), focus change starts a new search, daily limit waits until tomorrow, three failures stop the round, Turkey focus, hidden employers, company limit and duplicate listings, answers while busy are queued and used, off is remembered and closing is not, one loop thread, bad settings refused | WP4 (+WP1 for queue SQL) | giga-autopilot tests/autopilot.rs |
| `TestNoDoubleApplications` | 5: `worker_lost_after_opening_the_form_is_never_retried`, `job_is_dropped_after_two_real_failures`, `sent_application_cannot_be_resumed`, `crash_recovery`, `second_process_cannot_use_the_browser` | A worker lost after opening the form is never retried; two real failures drop the job; sent applications cannot be resumed; crash recovery; a second process cannot use the browser (flock) | WP4 (+WP1) | giga-autopilot tests/no_double.rs |
| `TestApplyYourself` | 6: `gated_jobs_are_listed_until_the_user_settles_them`, `nato_is_prepared_but_never_sent`, `failed_preparation_does_not_stop_applying`, `no_letter_where_nato_forbids_ai`, `prompt_is_sent_on_stdin`, `old_database_is_upgraded_with_reasons` | Gated jobs listed until settled; NATO prepared but never sent; failed preparation does not stop applying; no letter where NATO forbids AI; prompt on stdin; old database upgraded with reasons | WP1/WP2/WP4 | giga-core db tests, giga-jobs advice, giga-autopilot |
| `TestWorkerSandbox` | 2: `worker_has_no_built_in_tools_and_sees_only_its_folder`, `page_dumps_and_cv_copy_are_removed_but_screenshots_stay` | The worker has no built-in tools and only sees its folder; page dumps and CV copy removed, screenshots kept | WP3/WP4 | giga-engine browser tests, giga-autopilot |
| `TestClearHistory` | 1: `clear_keeps_daily_count_and_open_items` | Clearing keeps today's count and open items | WP1/WP4 | giga-core db, giga-autopilot |
| `TestServerSecurity` | 4: `other_websites_are_refused`, `bad_input_is_a_400`, `cv_with_turkish_letters_opens`, `static_files` | Other websites refused (Origin, Host); bad input is 400; CV with Turkish letters opens; static files only | WP5 | giga-server (auth tests done) + parity |

## `tests/test_browser_worker.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestClaudeCommand` | 3: `playwright`, `chrome`, `never_bypasses_permissions` | Exact Claude worker command for Playwright and Chrome; never bypassPermissions | WP3 | giga-engine browser |
| `TestRunnerChoice` | 3: `one_runner_per_engine`, `the_manager_uses_the_runner_of_the_chosen_engine`, `nothing_runs_after_stop` | One runner per engine; the manager uses the chosen engine's runner; nothing runs after Stop | WP3/WP4 | giga-engine, giga-autopilot worker |
| `TestSnapshotBoxes` | 3: `default_keeps_boxes_and_false_drops_them`, `each_runner`, `antigravity_is_told_about_large_snapshots` | `--snapshot-boxes` by default, dropped for Antigravity; agy told about large snapshots | WP3 | giga-engine mcp/browser |
| `TestProcessSlot` | 2: `terminate_without_a_process`, `finished_forgets_only_its_own_process` | terminate without a process; finished forgets only its own process | WP3 | giga-engine process |

## `tests/test_characterisation.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestGateTrackerToday` | 8: `a_login_wall_on_a_shared_session_portal_blocks_it_at_once`, `a_login_on_an_employer_site_reached_from_linkedin_does_not_count`, `other_sites_need_two_gates`, `dead_ends_and_unsent_jobs_block_with_no_progress`, `an_applied_job_resets_the_unsent_count`, `not_wanted_says_nothing_about_the_portal`, `only_workers_that_died_without_an_answer_count_as_failures`, `a_used_up_limit_breaks_the_round` | GateTracker rules | WP4 | giga-autopilot gates (+ golden/gates.json) |
| `TestCareerPageAddress` | 2: `accepted`, `refused` | clean_page_url accepted / refused | WP2 | giga-jobs career_pages (+ golden/clean_page_url.json) |
| `TestAutopilotSettingsCheck` | 2: `good_settings`, `bad_settings` | clean_autopilot_settings good / bad | WP1 | giga-core autopilot_settings (+ golden/clean_autopilot_settings.json) |
| `TestDiscoveredJobsToday` | 5: `external_ids`, `linkedin_rows`, `kariyer_rows_are_in_turkey`, `career_page_rows`, `failures` | External ids; LinkedIn, Kariyer and career-page rows; dropped items | WP2 | giga-jobs discovery (+ golden/external_ids.json, jobs_from_discovery.json) |
| `TestWorkerCommandsToday` | 3: `playwright_worker`, `chrome_worker_keeps_dont_ask_and_no_built_in_tools`, `timeout` | Exact Playwright worker command; Chrome keeps dontAsk and no tools; timeout code 124 | WP3 | giga-engine browser |
| `TestStatusShapes` | 3: `status_keys`, `daily_cap`, `automation_defaults_fill_in_missing_keys` | Status keys, autopilot keys, daily cap, defaults fill missing keys | WP4 | giga-autopilot |
| `TestAutomationConfigFiles` | 1: `both_entry_points_merge_the_same_way` | Server and CLI merge profile `automation` + automation.json the same way | WP1/WP5 | giga-core automation_config (+ golden/read_automation_config.json) |
| `TestRoutesToday` | 6: `get_shapes`, `post_routes_call_the_manager`, `discover_presets`, `every_route_is_still_there`, `job_actions`, `setup_problem_blocks_only_actions_that_apply` | Route shapes with a mocked manager; POST routes pass the right arguments; discover presets; every route present; job actions 404/400; setup problem blocks only applying routes | WP5 | giga-server tests/routes.rs (mock AutoApi) |

## `tests/test_desktop_auth.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestFromEnv` | 3: `off_without_the_variable`, `takes_the_secret_out_of_the_environment`, `refuses_a_short_secret` | Desktop secret: off without it, removed from the environment, short secrets refused | WP5/WP6 | giga-server auth (secret passed in memory now) |
| `TestGuardedServer` | 7: `refuses_requests_without_the_secret`, `header_or_cookie_lets_the_request_through`, `session_link_sets_the_cookie_and_goes_home`, `session_link_with_a_wrong_secret_sets_nothing`, `still_refuses_other_websites`, `other_methods_are_not_answered`, `routes_are_unchanged` | Without the secret 403; header or cookie pass; session link sets the cookie and redirects; wrong secret sets nothing; other sites still refused; other methods 501; routes unchanged | WP5 | giga-server auth + routes::dispatch |
| `TestEveryMethodIsGuarded` | 1: `methods_added_to_the_handler_are_guarded` | Methods added later are guarded too | WP5 | giga-server dispatch (every method goes through one function) |

## `tests/test_engine.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestEngineSelection` | 6: `names`, `picked_engine_wins_when_installed`, `falls_back_to_the_installed_engine`, `nothing_installed`, `models`, `choice_is_saved_with_the_other_settings` | Engine names; picked engine wins when installed; fallback; nothing installed; models; choice saved with the other settings | WP3 | giga-engine choice (+ golden/agy.json agy_model/normalize) |
| `TestTextHelper` | 4: `agy_text_call_has_no_tools_and_reads_the_prompt_from_stdin`, `claude_stays_the_default`, `agy_errors_are_raised`, `a_tool_that_ran_stops_the_text_call` | agy text call has no tools and reads the prompt from stdin; Claude stays default; agy errors raised; a tool that ran stops the text call | WP3 | giga-engine text |
| `TestBrowserWorker` | 7: `agy_browser_command_and_lockdown`, `model_comes_from_the_settings`, `chrome_engine_needs_claude`, `forbidden_tool_stops_the_worker`, `denied_attempts_are_not_violations`, `timeout_kills_the_process_group`, `quota_error_pauses_with_the_reset_time` | agy browser command and lock-down; model from settings; chrome needs Claude; forbidden tool stops the worker; denied attempts are not violations; timeout kills the group; quota error pauses with the reset time | WP3 | giga-engine agy/browser (fake agy scripts) |
| `TestOutputParsing` | 4: `result_event`, `deltas_when_there_is_no_result`, `json_envelope_and_errors`, `violations` | parse_agy_output: result event, deltas, json envelope and errors, violations | WP3 | giga-engine agy (+ golden/agy.json) |
| `TestLimitParsing` | 4: `reset_in_the_message`, `reset_from_agy_usage`, `fallback_and_unrelated_text`, `claude_parser_is_unchanged_for_claude` | Reset in the message, from agy usage, fallback, Claude parser unchanged | WP3 | giga-engine limits (+ golden/limits.json) |
| `TestReadiness` | 5: `signed_in_antigravity_is_ready`, `signed_out_antigravity_is_not_ready`, `sign_in_check_is_cached`, `claude`, `missing_engine` | Signed-in / signed-out Antigravity, cached check, Claude, missing engine | WP3 | giga-engine choice |
| `TestGuardHook` | 2: `only_playwright_tools_pass`, `text_mode_denies_everything` | Only Playwright tools pass; text mode denies everything | WP3 (done) | giga-engine guard (ported, passing) |

## `tests/test_fixes.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestStopBeforeTheWorkerStarts` | 4: `a_new_run_is_cancelled_and_nothing_starts`, `a_run_waiting_for_the_user_stays_waiting`, `a_stop_that_lands_while_the_process_starts_ends_it`, `a_graceful_stop_lets_a_running_worker_finish` | Stop before start cancels and starts nothing; a run waiting for the user stays waiting; a stop while the process starts ends it; graceful stop lets the worker finish | WP3/WP4 | giga-engine process, giga-autopilot |
| `TestNoSecondApplicationFromTheQueue` | 2: `a_run_queued_during_the_same_job_is_cancelled`, `a_run_for_a_job_applied_long_before_still_runs` | A run queued during the same job is cancelled; one for a job applied long before still runs | WP1/WP4 | giga-core db handled_by_another_run, giga-autopilot |
| `TestTextCallsHaveNoTools` | 2: `no_mcp_servers_no_tools_nothing_saved`, `claude_outside_path_is_found_like_the_browser_worker_finds_it` | No MCP servers, no tools, nothing saved; claude outside PATH found like the worker finds it | WP3 | giga-engine text |
| `TestChromeWorkerHasNoOtherMcpServers` | 1: `strict_mcp_config` | `--strict-mcp-config` with --chrome | WP3 | giga-engine browser |
| `TestOnlyThisComputerMayUseTheServer` | 2: `other_computers_are_refused`, `this_computer_still_works` | Other computers refused; this computer works | WP5 (done) | giga-server auth (ported, passing) |
| `TestRequestBodyMustBeAnObject` | 1: `400` | Non-object body is 400 | WP5 | giga-server routes::read_json |
| `TestLoginBrowserTakesOnlyWebAddresses` | 1: `switches_and_other_schemes_are_dropped` | Switches and other schemes dropped from the login browser's URLs | WP3 | giga-engine mcp |
| `TestDiscoveredAddressesAreChecked` | 1: `only_public_web_addresses_are_kept` | Only public web addresses kept from discovery | WP2 | giga-jobs discovery |
| `TestBrokenStateFilesDoNotCrash` | 2: `career_pages`, `site_profiles` | Broken career_pages.json / site_profiles.json read as empty | WP2/WP4 | giga-jobs career_pages, giga-autopilot |
| `TestOddAgyEventsDoNotCrash` | 1: `skipped` | Odd agy events are skipped | WP3 | giga-engine agy |
| `TestPreflightShowsTheRealDailyLimit` | 1: `same_number_as_auto_apply` | CLI preflight shows the same cap auto-apply uses | WP5 | giga-cli |

## `tests/test_setup.py`

| Class | Tests | Pins | Package | Rust home |
|---|---|---|---|---|
| `TestAboutYou` | 10: `new_installation_copies_the_example`, `example_person_never_leaks_into_a_real_profile`, `saving_without_changes_keeps_everything`, `answers_learned_meanwhile_are_kept`, `corrected_name_and_unclear_location`, `missing_cv_stays_chosen_and_home_paths_work`, `bad_input_is_refused`, `cv_upload`, `read_cv_checks_the_shape`, `guidance` | New installation copies the example; the example person never leaks; saving without changes keeps everything; answers learned meanwhile kept; corrected name and unclear location; missing CV stays chosen and ~ works; bad input refused; CV upload; read_cv checks the shape; guidance | WP2 (+WP1 load_config) | giga-jobs setup/advice |
| `TestUsageLimit` | 9: `reset_time`, `waits_for_the_reset_and_keeps_the_job`, `limit_after_submit_is_not_retried`, `unwanted_jobs`, `reset_that_has_just_passed`, `limit_keeps_everything_the_user_queued`, `limit_keeps_an_item_that_needs_the_user`, `old_screenshot_says_nothing_about_a_new_attempt`, `autopilot_waits_for_a_finished_setup` | Reset time; waits for the reset and keeps the job; limit after submit not retried; unwanted jobs; reset just passed; limit keeps queued and needs-you items; old screenshot says nothing about a new attempt; autopilot waits for a finished setup | WP3/WP4 | giga-engine limits, giga-autopilot |
| `TestSearches` | 2: `one_failed_search_keeps_the_results_of_the_others`, `own_job_titles_count_as_a_match` | One failed search keeps the others' results; own job titles count as a match | WP2 | giga-jobs harvester (fake Fetch), scorer |
| `TestWantedCompanies` | 1: `wanted_companies_go_first_with_a_lower_score` | Wanted companies go first with a lower score | WP1/WP4 | giga-core db queue, giga-autopilot |
| `TestReplies` | 2: `applications_and_summary`, `choosing_another_cv_updates_open_jobs_only` | Applications and summary; choosing another CV updates open jobs only | WP1/WP5 | giga-core db, giga-server |

Total: 213 Python tests.

Desktop shell tests (`desktop/src-tauri`, Rust): unit tests per module plus `tests/security_config.rs`; they stay
and must keep passing (WP6). The fake Python server they use (`tests/fixtures/fake_server.py`) is replaced by an
in-process `giga_server::serve` on a temporary root, or kept only for the port and process-group tests of code
that WP6 deletes.
