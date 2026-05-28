with open('src/main.rs', 'r') as f:
    text = f.read()
text = text.replace(');,', '),')
with open('src/main.rs', 'w') as f:
    f.write(text)
