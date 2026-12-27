import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import { App } from './app/App'
import './styles/tokens.css'
import './styles/base.css'
import './styles/shell.css'
import './styles/chat.css'
import './styles/tools.css'
import './styles/report.css'
import './styles/composer.css'
import './styles/panels.css'
import './styles/settings.css'
import './styles/z-extra.css'

const root = document.getElementById('root')
if (!root) throw new Error('#root 缺失')

createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
