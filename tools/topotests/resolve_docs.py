import re, sys
p = sys.argv[1]
s = open(p, encoding='utf8', newline='').read()
s = re.sub(r'<<<<<<< [^\n]*\r?\n(.*?)=======\r?\n(.*?)>>>>>>> [^\n]*\r?\n', lambda m: m.group(1) + m.group(2), s, flags=re.S)
open(p, 'w', encoding='utf8', newline='').write(s)
