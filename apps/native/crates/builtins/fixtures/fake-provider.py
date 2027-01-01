#!/usr/bin/python3
"""Synthetic Codex and Claude peer over real pipes. No account or network."""
import json
import os
import sys
import threading
import time

LOCK = threading.Lock()
STREAMING = threading.Event()


def emit(value):
    with LOCK:
        print(json.dumps(value), flush=True)


def signed_in():
    if os.path.exists(flag('out')):
        return False
    return os.environ.get('PM_FAKE_PROVIDER') != 'signed-out' or os.path.exists(flag('in'))


def flag(state):
    home = os.environ.get('CODEX_HOME') or os.environ['CLAUDE_CONFIG_DIR']
    return os.path.join(home, 'fake-signed-' + state)


def sign_in():
    open(flag('in'), 'w').close()
    if os.path.exists(flag('out')):
        os.remove(flag('out'))


def sign_out():
    if os.path.exists(flag('in')):
        os.remove(flag('in'))
    open(flag('out'), 'w').close()


def stream(turn):
    """A token every few milliseconds until interrupted, as a long reply is."""
    STREAMING.set()
    while STREAMING.is_set():
        emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'answer', 'delta': 'token '}})
        time.sleep(0.003)


# A long turn for on-screen review (`Work:`): reasoning, commands, edits and
# a search arrive one by one; a steer mid-turn is read at the next step and
# answered there; an interrupt ends it at once.
WORK = [
    ('think', 'Reading the project to see what the title sequence uses.'),
    ('cmd', 'ls -la Assets/Titles', 'intro.mov\nlower-third.mov\nlogo.png', 0),
    ('mcp', 'get_project_state', 'Composition "Intro" · 6 layers · 12 s'),
    ('cmd', "rg -n 'fade' scripts/titles.ts", 'scripts/titles.ts:14:  fadeIn(0.4)\nscripts/titles.ts:31:  fadeOut(0.6)', 0),
    ('file', ['scripts/titles.ts']),
    ('cmd', 'bun test titles', 'error: expected 0.4 to equal 0.5\n    at titles.test.ts:12:5\n\n1 fail', 1),
    ('think', 'The test pins the old fade length. Updating it to the new timing.'),
    ('file', ['scripts/titles.test.ts']),
    ('cmd', 'bun test titles', '3 pass\n0 fail', 0),
    ('search', 'ease out curve for title fades'),
    ('mcp', 'render_frames', 'Rendered 4 frames of "Intro"'),
]
STEERS = []
WORK_STOP = threading.Event()
WORKING = threading.Event()


def work(turn, prompt):
    WORKING.set()
    try:
        working(turn)
    finally:
        WORKING.clear()


def working(turn):
    step = float(os.environ.get('PM_FAKE_STEP', '1.4'))
    n = 0

    def item(kind, body):
        nonlocal n
        n += 1
        return {'id': f'w{n}', 'type': kind, **body}

    def wait(seconds):
        return WORK_STOP.wait(seconds)

    def think(words):
        nonlocal n
        rid = f'r{n}'
        n += 1
        for word in words.split(' '):
            emit({'method': 'item/reasoning/summaryTextDelta', 'params': {**turn, 'itemId': rid, 'delta': word + ' '}})
            if wait(0.04):
                return True
        return wait(step * 0.6)

    heard = []
    for entry in WORK:
        while STEERS:
            note = STEERS.pop(0)
            heard.append(note)
            if think('You asked: "' + note + '". Adjusting the plan for that.'):
                return
        kind = entry[0]
        if kind == 'think':
            if think(entry[1]):
                return
            continue
        if kind == 'cmd':
            it = item('commandExecution', {'command': entry[1]})
            emit({'method': 'item/started', 'params': {**turn, 'item': {**it, 'status': 'inProgress'}}})
            if wait(step):
                return
            emit({'method': 'item/completed', 'params': {**turn, 'item': {**it, 'status': 'failed' if entry[3] else 'completed',
                'aggregatedOutput': entry[2], 'exitCode': entry[3]}}})
        elif kind == 'mcp':
            it = item('mcpToolCall', {'server': 'powermove', 'tool': entry[1], 'arguments': {}})
            emit({'method': 'item/started', 'params': {**turn, 'item': {**it, 'status': 'inProgress'}}})
            if wait(step):
                return
            emit({'method': 'item/completed', 'params': {**turn, 'item': {**it, 'status': 'completed', 'result': entry[2]}}})
        elif kind == 'file':
            changes = [{'path': p, 'kind': 'update'} for p in entry[1]]
            it = item('fileChange', {'changes': changes})
            emit({'method': 'item/started', 'params': {**turn, 'item': {**it, 'status': 'inProgress'}}})
            if wait(step * 0.5):
                return
            emit({'method': 'item/completed', 'params': {**turn, 'item': {**it, 'status': 'completed'}}})
        elif kind == 'search':
            it = item('webSearch', {'query': entry[1]})
            emit({'method': 'item/started', 'params': {**turn, 'item': {**it, 'status': 'inProgress'}}})
            if wait(step):
                return
            emit({'method': 'item/completed', 'params': {**turn, 'item': {**it, 'status': 'completed'}}})
        if wait(step * 0.3):
            return
    heard += STEERS
    text = 'Updated the title fades to 0.5 s and fixed the test that pinned the old timing. All 3 title tests pass.'
    if heard:
        text += ' I also took your note into account: ' + ' / '.join(heard)
    emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'answer', 'delta': text}})
    emit({'method': 'item/completed', 'params': {**turn, 'item': {'id': 'answer', 'type': 'agentMessage', 'text': text}}})
    emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'completed', 'error': None}}})


def claude_auth(step):
    if step == 'status':
        emit({'loggedIn': signed_in(), 'email': 'user@example.invalid', 'subscriptionType': 'pro'})
    elif step == 'login':
        sign_in()
    else:
        sign_out()


def claude_models():
    json.loads(sys.stdin.readline())
    emit({'type': 'control_response', 'response': {'subtype': 'success', 'request_id': 'models', 'response': {'models': [
        {'value': 'fixture', 'displayName': 'Fixture', 'supportedEffortLevels': ['low', 'high']}]}}})
    sys.stdin.read()


def claude_control(subtype_request):
    emit({'type': 'control_request', 'request_id': 'control', 'request': {'subtype': 'can_use_tool', **subtype_request}})
    return json.loads(sys.stdin.readline())['response']['response']


def claude():
    for line in sys.stdin:
        message = json.loads(line)
        if message.get('type') == 'user':
            break
        assert message['type'] == 'control_request' and message['request']['subtype'] == 'initialize'
        emit({'type': 'control_response', 'response': {
            'subtype': 'success', 'request_id': message['request_id'], 'response': {}}})
    else:
        return
    if os.environ.get('PM_FAKE_PROVIDER') == 'approval':
        decision = claude_control({'tool_name': 'Bash', 'tool_use_id': 'tool', 'input': {'command': 'touch outside'}})
        answer = decision['behavior']
    else:
        decision = claude_control({'tool_name': 'AskUserQuestion', 'tool_use_id': 'question', 'input': {
            'questions': [{'question': 'Choose a style?', 'options': [{'label': 'Soft'}]}]}})
        answer = decision['updatedInput']['answers']['Choose a style?']
    emit({'type': 'assistant', 'session_id': 'session', 'message': {
        'content': [{'type': 'text', 'text': 'Using ' + answer}]}})
    emit({'type': 'result', 'structured_output': {'reply': 'Using ' + answer}})


def remember(turn, text):
    # The turn keeps a project note through Powermove's script tool, as a real
    # one does: the test writes the note into the project, then releases the
    # tool's reply naming it.
    release = os.environ.get('PM_FAKE_MEMORY_RELEASE')
    deadline = time.monotonic() + 20
    while release and not os.path.exists(release) and time.monotonic() < deadline:
        time.sleep(0.005)
    note = os.environ.get('PM_FAKE_MEMORY_ID', 'kept')
    reply = {'ok': True, 'changed': False, 'calls': 'project_memory', 'trace': [
        {'index': 0, 'tool': 'project_memory', 'op': 'project_memory.add', 'ok': True,
         'label': 'Remember: ' + text, 'memory': {'operation': 'add', 'id': note, 'text': text}}]}
    call = {'id': 'remember', 'type': 'mcpToolCall', 'server': 'powermove', 'tool': 'run_script', 'arguments': {}}
    emit({'method': 'item/started', 'params': {**turn, 'item': {**call, 'status': 'inProgress'}}})
    emit({'method': 'item/completed', 'params': {**turn, 'item': {
        **call, 'status': 'completed', 'result': {'content': [{'type': 'text', 'text': json.dumps(reply)}]}}}})
    text = 'Remembered: ' + text
    emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'answer', 'delta': text}})
    emit({'method': 'item/completed', 'params': {**turn, 'item': {'id': 'answer', 'type': 'agentMessage', 'text': text}}})
    emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'completed', 'error': None}}})


def codex():
    mode = os.environ.get('PM_FAKE_PROVIDER', 'reply')
    turn = {'threadId': 'thread', 'turnId': 'turn'}
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get('method')
        if request.get('id') == 900 and 'result' in request:
            # The held question was answered.
            text = 'Answered: ' + json.dumps(request['result'].get('answers', {}), sort_keys=True)
            emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'answer', 'delta': text}})
            emit({'method': 'item/completed', 'params': {**turn, 'item': {'id': 'answer', 'type': 'agentMessage', 'text': text}}})
            emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'completed', 'error': None}}})
        elif method == 'initialize':
            emit({'id': request['id'], 'result': {}})
        elif method == 'account/read':
            account = {'type': 'chatgpt', 'email': 'user@example.invalid', 'planType': 'plus'}
            emit({'id': request['id'], 'result': {'account': account if signed_in() else None}})
        elif method == 'account/login/start':
            emit({'id': request['id'], 'result': {'type': 'chatgpt', 'loginId': 'login', 'authUrl': 'https://chatgpt.com/auth'}})
            sign_in()
            emit({'method': 'account/login/completed', 'params': {'loginId': 'login', 'success': True}})
        elif method == 'account/logout':
            sign_out()
            emit({'id': request['id'], 'result': {}})
        elif method == 'model/list':
            # The default model, one with other efforts and one with none.
            emit({'id': request['id'], 'result': {'data': [{'model': 'fixture-5', 'displayName': 'Fixture 5', 'hidden': False,
                'isDefault': True, 'defaultReasoningEffort': 'high',
                'supportedReasoningEfforts': [{'reasoningEffort': 'low'}, {'reasoningEffort': 'high'}]},
                {'model': 'fixture-6', 'displayName': 'Fixture 6', 'hidden': False, 'isDefault': False,
                 'defaultReasoningEffort': 'medium',
                 'supportedReasoningEfforts': [{'reasoningEffort': 'low'}, {'reasoningEffort': 'medium'},
                                               {'reasoningEffort': 'xhigh'}]},
                {'model': 'fixture-plain', 'displayName': 'Fixture Plain', 'hidden': False, 'isDefault': False,
                 'supportedReasoningEfforts': []}]}})
        elif method == 'thread/start':
            emit({'id': request['id'], 'result': {'thread': {'id': 'thread'}}})
        elif method == 'thread/resume':
            # A thread this server kept: the same id answers.
            if os.environ.get('PM_FAKE_REQUESTS'):
                with open(os.environ['PM_FAKE_REQUESTS'], 'a') as record:
                    record.write(json.dumps({'cwd': os.getcwd(), 'pid': os.getpid(), 'request': request}) + '\n')
            emit({'id': request['id'], 'result': {'thread': {'id': request['params']['threadId']}}})
        elif method == 'turn/start':
            emit({'id': request['id'], 'result': {'turn': {'id': 'turn', 'status': 'inProgress'}}})
            emit({'method': 'turn/started', 'params': {'threadId': 'thread', 'turn': {'id': 'turn'}}})
            if os.environ.get('PM_FAKE_REQUESTS'):
                with open(os.environ['PM_FAKE_REQUESTS'], 'a') as record:
                    record.write(json.dumps({'cwd': os.getcwd(), 'pid': os.getpid(), 'request': request}) + '\n')
            prompt = request['params']['input'][0]['text']
            # Attachment metadata follows the brief; it is not a fixture command.
            last = prompt.rsplit('\n\nATTACHED FILES\n', 1)[0].split('\n')[-1]
            if last.startswith('Secret:'):
                emit({'id': 900, 'method': 'item/tool/requestUserInput', 'params': {**turn, 'itemId': 'q1', 'isBlocking': True,
                    'questions': [{'id': 'pin', 'question': 'What is the PIN?', 'isSecret': True}]}})
            elif last.startswith('Remember:'):
                threading.Thread(target=remember, args=(turn, last[len('Remember:'):].strip()), daemon=True).start()
            elif mode == 'stream':
                threading.Thread(target=stream, args=(turn,), daemon=True).start()
            elif last.startswith('Work:'):
                threading.Thread(target=work, args=(turn, prompt), daemon=True).start()
            elif last.startswith('Fail:') and not os.path.exists(flag('failed')):
                # Fails once, as an overloaded service does; Try Again works.
                open(flag('failed'), 'w').close()
                time.sleep(0.8)
                emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'failed',
                    'error': {'message': 'The model is overloaded right now. Please try again in a moment.'}}}})
            elif mode != 'hold' and not last.startswith('Hold:'):
                if mode == 'slow':
                    release = os.environ.get('PM_FAKE_CHILD_RELEASE')
                    if release and last == 'Child brief':
                        # The test observes the parent's held state before allowing
                        # this child to finish, rather than racing two sleeps.
                        deadline = time.monotonic() + 20
                        while not os.path.exists(release) and time.monotonic() < deadline:
                            time.sleep(0.005)
                    else:
                        time.sleep(float(os.environ.get('PM_FAKE_DELAY', '0.4')))
                elif last.startswith('Slow:'):
                    time.sleep(12)
                if mode == 'reply_with_work':
                    command = {'id': 'cmd', 'type': 'commandExecution', 'command': 'ls -la'}
                    emit({'method': 'item/started', 'params': {**turn, 'item': {**command, 'status': 'inProgress'}}})
                    emit({'method': 'item/completed', 'params': {**turn, 'item': {
                        **command, 'status': 'completed', 'aggregatedOutput': 'project.pmv', 'exitCode': 0}}})
                text = 'Saw: ' + request['params']['input'][0]['text'].split('\n')[-1]
                emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'answer', 'delta': text}})
                emit({'method': 'item/completed', 'params': {**turn, 'item': {'id': 'answer', 'type': 'agentMessage', 'text': text}}})
                emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'completed', 'error': None}}})
        elif method == 'turn/steer':
            # More input during the turn: acknowledged, written down for the
            # test, and answered so the conversation shows it arrived.
            text = request['params']['input'][0]['text']
            log = os.environ.get('PM_FAKE_LOG')
            if log:
                with open(log, 'a') as file:
                    file.write('steer ' + text + '\n')
            emit({'id': request['id'], 'result': {'turnId': request['params'].get('expectedTurnId')}})
            if WORKING.is_set():
                # A working turn reads it at its next step.
                STEERS.append(text.split('\n')[-1])
                continue
            reply = 'Steered: ' + text.split('\n')[-1]
            emit({'method': 'item/agentMessage/delta', 'params': {**turn, 'itemId': 'steered', 'delta': reply}})
            emit({'method': 'item/completed', 'params': {**turn, 'item': {'id': 'steered', 'type': 'agentMessage', 'text': reply}}})
        elif method == 'turn/interrupt':
            STREAMING.clear()
            WORK_STOP.set()
            emit({'id': request['id'], 'result': {}})
            emit({'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'interrupted', 'error': None}}})


def codex_exec():
    """`codex exec --json` (project access): the prompt is the last argument,
    events are JSON lines, the reply also goes to --output-last-message."""
    last = sys.argv[-1].split('\n')[-1]
    output = sys.argv[sys.argv.index('--output-last-message') + 1]
    emit({'type': 'thread.started', 'thread_id': 'exec-thread'})
    emit({'type': 'turn.started'})
    if os.environ.get('PM_FAKE_PROVIDER') == 'hold' or last.startswith('Hold:'):
        sys.stdin.read()
        return
    emit({'type': 'item.started', 'item': {'id': 'cmd', 'type': 'command_execution', 'command': 'ls -la', 'status': 'in_progress'}})
    emit({'type': 'item.completed', 'item': {'id': 'cmd', 'type': 'command_execution', 'command': 'ls -la',
        'aggregated_output': 'project.pmv', 'exit_code': 0, 'status': 'completed'}})
    reply = json.dumps({'reply': 'Saw: ' + last})
    emit({'type': 'item.completed', 'item': {'id': 'answer', 'type': 'agent_message', 'text': reply}})
    with open(output, 'w') as file:
        file.write(reply)
    emit({'type': 'turn.completed', 'usage': {'input_tokens': 1, 'output_tokens': 1}})


if os.environ.get('PM_FAKE_RECORD') and '--allowedTools' in sys.argv:
    with open(os.environ['PM_FAKE_RECORD'], 'w') as record:
        json.dump(sys.argv, record)
if sys.argv[1:2] == ['auth']:
    claude_auth(sys.argv[2])
elif '--setting-sources' in sys.argv:
    claude_models()
elif os.path.basename(sys.argv[0]) == 'claude' or '--print' in sys.argv:
    claude()
elif 'exec' in sys.argv:
    codex_exec()
else:
    codex()
